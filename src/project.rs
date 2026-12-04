//! Project and Task hooks, and the roll-ups that keep project and task figures in step with
//! timesheets, invoices and task progress.

use crate::logic::{CANCELLED, CLOSED_PROJECT, DONE, STARTED, dependency_cycle, weighted_progress};
use crate::{lock, unknown_users};
use async_trait::async_trait;
use chrono::NaiveDate;
use ferrum_domain::util::{b, d, elevated, get, id, money, rows, s, set, sys};
use ferrum_kernel::{Ctx, Doc, DocHook, Error, FieldError, HookCtx, Kernel, Result, Tx};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

/// A record read with engine rights; `None` when it does not exist (links stored in columns are
/// only checked by their foreign key at write time, after the hooks).
pub(crate) async fn try_get(k: &Kernel, ctx: &Ctx, tx: &mut Tx, entity: &str, record: Uuid) -> Result<Option<Doc>> {
    match get(k, ctx, tx, entity, record).await {
        Ok(doc) => Ok(Some(doc)),
        Err(Error::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `TASK-00012 Design` / `PROJ-0003 Website` for messages.
pub(crate) fn label(doc: &Doc) -> String {
    let title = s(doc, "subject").or_else(|| s(doc, "project_name")).unwrap_or_default();
    match s(doc, "number") {
        Some(n) => format!("{n} {title}").trim().to_string(),
        None => title.to_string(),
    }
}

fn task_label(number: Option<String>, subject: Option<String>) -> String {
    format!("{} {}", number.unwrap_or_default(), subject.unwrap_or_default()).trim().to_string()
}

// ───────────────────────────── projects ─────────────────────────────

pub struct ProjectHook;

/// The tables of the records that follow their project's privacy (`project_private`).
const PRIVATE_TABLES: [(&str, &str); 9] = [
    ("Task", "e_task"),
    ("ProjectRisk", "e_project_risk"),
    ("ProjectIssue", "e_project_issue"),
    ("ChangeRequest", "e_change_request"),
    ("ResourceAllocation", "e_resource_allocation"),
    ("ProjectBaseline", "e_project_baseline"),
    ("ProjectUpdate", "e_project_update"),
    ("Sprint", "e_sprint"),
    ("TaskImport", "e_task_import"),
];

/// The records a customer's portal people reach by their project being shared: `(entity, table, the link to the project,
/// the copy of `proj_shared`)`.
const SHARED_TABLES: [(&str, &str, &str, &str); 3] = [
    ("Task", "e_task", "project", "project_shared"),
    ("Timesheet", "e_timesheet", "portal_project", "portal_shared"),
    ("SalesInvoice", "e_sales_invoice", "project", "proj_project_shared"),
];

/// Copies a project's flag onto each of its records in `(entity, table, link to the project, flag)` that differs, in
/// id order under their row locks, through the kernel's derived write (no audit line or event: the project's own
/// `update` line records the change). An entity or field the workspace lacks is skipped.
async fn mirror(hc: &mut HookCtx<'_>, project: Uuid, (entity, table, link, flag): (&str, &str, &str, &str), value: bool) -> Result<()> {
    if hc.ctx.schema.entity(entity).is_none_or(|e| e.field(flag).is_none()) {
        return Ok(());
    }
    let sql = format!("select id from {table} where tenant_id = $1 and {link} = $2 and {flag} is distinct from $3 order by id for update");
    let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(hc.ctx.tenant).bind(project).bind(value).fetch_all(&mut **hc.tx).await?;
    let engine = sys(hc.ctx);
    for rid in ids {
        hc.kernel.set_values_tx(&engine, hc.tx, entity, rid, Doc::from_iter([(flag.to_string(), json!(value))])).await?;
    }
    Ok(())
}

/// The project's tasks that are neither completed nor cancelled, as `(id, label)`.
async fn open_tasks(tx: &mut Tx, tenant: Uuid, project: Uuid) -> Result<Vec<(Uuid, String)>> {
    let open: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        "select id, number, subject from e_task where tenant_id = $1 and project = $2 and coalesce(status_category, '') not in ('Done', 'Cancelled') order by number",
    )
    .bind(tenant)
    .bind(project)
    .fetch_all(&mut **tx)
    .await?;
    Ok(open.into_iter().map(|(i, n, subj)| (i, task_label(n, subj))).collect())
}

fn open_tasks_message(open: &[(Uuid, String)]) -> String {
    let names: Vec<&str> = open.iter().take(5).map(|t| t.1.as_str()).collect();
    format!(
        "{} task(s) are still open ({}{}); complete or cancel them, or run Complete Project with force to cancel them",
        open.len(),
        names.join(", "),
        if open.len() > 5 { ", …" } else { "" }
    )
}

#[async_trait]
impl DocHook for ProjectHook {
    async fn before_validate(&self, hc: &mut HookCtx<'_>, doc: &mut Doc) -> Result<()> {
        let Some(pid) = id(doc, "id") else { return Ok(()) };
        if s(doc, "status") == Some("Completed") {
            let open = open_tasks(hc.tx, hc.ctx.tenant, pid).await?;
            if !open.is_empty() {
                return Err(Error::field("status", open_tasks_message(&open)));
            }
        }
        let derived = project_derived(hc.tx, hc.ctx, pid, doc, None).await?;
        doc.extend(derived);
        Ok(())
    }

    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, params: &Value) -> Result<Option<Value>> {
        match name {
            "make_sales_invoice" => crate::billing::invoice_project(hc, doc, params).await.map(Some),
            "complete" => complete(hc, doc, params).await.map(Some),
            "make_feed_link" => crate::feed::make(hc, doc).await.map(Some),
            "remove_feed_link" => crate::feed::remove(hc, doc).await.map(Some),
            "set_baseline" => crate::planning::take_baseline(hc, doc, params.get("name").and_then(Value::as_str).unwrap_or_default()).await.map(Some),
            "save_as_template" => crate::template::copy(hc, doc, true, params).await.map(Some),
            "create_from_template" => crate::template::copy(hc, doc, false, params).await.map(Some),
            _ => Ok(None),
        }
    }

    async fn after_save(&self, hc: &mut HookCtx<'_>, doc: &Doc, old: Option<&Doc>) -> Result<()> {
        // Whether a project is private is copied onto its records, which permission rules read: a
        // change reaches them in the same transaction, so nobody reads one in between.
        let private = b(doc, "proj_private");
        if let (Some(pid), Some(o)) = (id(doc, "id"), old)
            && b(o, "proj_private") != private
        {
            for (entity, table) in PRIVATE_TABLES {
                mirror(hc, pid, (entity, table, "project", "project_private"), private).await?;
            }
        }
        // The same for whether it is shared with its customer's portal people.
        let shared = b(doc, "proj_shared");
        if let (Some(pid), Some(o)) = (id(doc, "id"), old)
            && b(o, "proj_shared") != shared
        {
            for place in SHARED_TABLES {
                mirror(hc, pid, place, shared).await?;
            }
        }
        Ok(())
    }

    async fn validate(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        let mut errors = Vec::new();
        if let Some(pm) = s(doc, "proj_project_manager")
            && !unknown_users(hc.tx, hc.ctx.tenant, &[pm.to_string()]).await?.is_empty()
        {
            errors.push(FieldError::new("proj_project_manager", "no user has this email"));
        }
        // The team: each person once, and (when newly added) a user of this tenant.
        let team: Vec<String> = rows(doc, "proj_members").iter().map(|r| s(r, "person").unwrap_or_default().trim().to_lowercase()).collect();
        let unknown = unknown_users(hc.tx, hc.ctx.tenant, &team).await?;
        for (i, e) in team.iter().enumerate() {
            if team[..i].contains(e) {
                errors.push(FieldError::new("person", "is on the team twice").in_row("proj_members", i));
            } else if unknown.contains(e) {
                errors.push(FieldError::new("person", "no user has this email").in_row("proj_members", i));
            }
        }
        if let Some(cc) = id(doc, "proj_cost_center") {
            let center = get(hc.kernel, hc.ctx, hc.tx, "CostCenter", cc).await?;
            if id(&center, "company") != id(doc, "company") {
                errors.push(FieldError::new("proj_cost_center", "belongs to another company"));
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(Error::Validation(errors)) }
    }
}

/// `complete`: refused while tasks are open unless `force` is set, which cancels them first. Every
/// change goes through the task and project pipelines, so it is validated, audited and published.
async fn complete(hc: &mut HookCtx<'_>, doc: &Doc, params: &Value) -> Result<Value> {
    let pid = id(doc, "id").ok_or_else(|| Error::internal("project without id"))?;
    // true from the API, "Yes" from the page's choice.
    let force = matches!(params.get("force"), Some(Value::Bool(true))) || matches!(params.get("force").and_then(Value::as_str), Some("true" | "1" | "Yes"));
    let open = open_tasks(hc.tx, hc.ctx.tenant, pid).await?;
    if !open.is_empty() && !force {
        return Err(Error::invalid(open_tasks_message(&open)));
    }
    let actor = elevated(hc.ctx);
    if !open.is_empty() {
        let cancel = crate::status::patch_to(hc.ctx, hc.tx, doc, CANCELLED).await?;
        for (task, _) in &open {
            hc.kernel.update_tx(&actor, hc.tx, "Task", *task, cancel.clone(), None).await?;
        }
    }
    let mut done = Doc::new();
    done.insert("status".into(), json!("Completed"));
    hc.kernel.update_tx(&actor, hc.tx, "Project", pid, done, None).await?;
    Ok(json!({"status": "Completed", "cancelled_tasks": open.len()}))
}

/// Figures derived from submitted time logs, billed milestones and (unless % complete is manual)
/// task progress, recomputed from their sources every time so they cannot drift.
pub(crate) async fn project_derived(tx: &mut Tx, ctx: &Ctx, project: Uuid, doc: &Doc, without_task: Option<Uuid>) -> Result<Doc> {
    let tenant = ctx.tenant;
    // A log's days, where the workspace is: the day it is on (its start's), and its end's day.
    let (hours, cost, billable, billed, first, last): (Decimal, Decimal, Decimal, Decimal, Option<NaiveDate>, Option<NaiveDate>) = sqlx::query_as(
        "select coalesce(sum(l.hours), 0), coalesce(sum(l.costing_amount), 0), \
         coalesce(sum(l.billing_amount) filter (where l.is_billable), 0), coalesce(sum(l.billing_amount) filter (where l.billed), 0), \
         min(l.day), max(coalesce((l.to_time at time zone $3)::date, l.day)) \
         from e_timesheet__time_logs l join e_timesheet t on t.tenant_id = l.tenant_id and t.id = l.parent_id \
         where l.tenant_id = $1 and l.project = $2 and t.docstatus = 1",
    )
    .bind(tenant)
    .bind(project)
    .bind(crate::zone(ctx).name())
    .fetch_one(&mut **tx)
    .await?;
    // With each task, whether it has sub-tasks that are not cancelled (then it is those sub-tasks).
    let tasks: Vec<(Option<String>, Option<Decimal>, Option<Decimal>, Option<Uuid>, Option<Decimal>, bool)> = sqlx::query_as(
        "select t.status_category, t.progress, t.expected_hours, t.sales_invoice, t.billed_amount, \
         exists (select 1 from e_task c where c.tenant_id = t.tenant_id and c.parent_task = t.id and ($3::uuid is null or c.id <> $3) \
                 and c.status_category is distinct from 'Cancelled') \
         from e_task t where t.tenant_id = $1 and t.project = $2 and ($3::uuid is null or t.id <> $3)",
    )
    .bind(tenant)
    .bind(project)
    .bind(without_task)
    .fetch_all(&mut **tx)
    .await?;
    let milestones: Decimal = tasks.iter().filter(|t| t.3.is_some()).map(|t| t.4.unwrap_or_default()).sum();
    let date = |t: Option<NaiveDate>| t.map(|t| json!(t.to_string())).unwrap_or(Value::Null);
    let mut v = Doc::new();
    v.insert("proj_actual_hours".into(), money(hours));
    v.insert("proj_costing_amount".into(), money(cost));
    v.insert("proj_billable_amount".into(), money(billable));
    v.insert("proj_billed_amount".into(), money(billed + milestones));
    v.insert("proj_actual_start_date".into(), date(first));
    v.insert("proj_actual_end_date".into(), date(last));
    if s(doc, "proj_percent_complete_method") != Some("Manual") {
        let progress: Vec<(String, Decimal, Decimal, bool)> =
            tasks.into_iter().map(|(cat, p, h, _, _, parent)| (cat.unwrap_or_default(), p.unwrap_or_default(), h.unwrap_or_default(), parent)).collect();
        v.insert("proj_percent_complete".into(), money(weighted_progress(&progress)));
    }
    Ok(v)
}

/// Recomputes a project's derived figures under its row lock, so concurrent roll-ups queue and
/// each sees the other's committed time.
pub(crate) async fn refresh_project(k: &Kernel, ctx: &Ctx, tx: &mut Tx, project: Uuid, without_task: Option<Uuid>) -> Result<()> {
    let sctx = sys(ctx);
    let doc = k.get_tx(&sctx, tx, "Project", project, true).await?;
    let v = project_derived(tx, ctx, project, &doc, without_task).await?;
    k.set_values_tx(&sctx, tx, "Project", project, v).await
}

/// Recomputes a task's actual hours from submitted time, under its row lock.
pub(crate) async fn refresh_task(k: &Kernel, ctx: &Ctx, tx: &mut Tx, task: Uuid) -> Result<()> {
    lock(tx, "e_task", ctx.tenant, &[task]).await?;
    let hours: Decimal = sqlx::query_scalar(
        "select coalesce(sum(l.hours), 0) from e_timesheet__time_logs l join e_timesheet t on t.tenant_id = l.tenant_id and t.id = l.parent_id \
         where l.tenant_id = $1 and l.task = $2 and t.docstatus = 1",
    )
    .bind(ctx.tenant)
    .bind(task)
    .fetch_one(&mut **tx)
    .await?;
    let mut v = Doc::new();
    v.insert("actual_hours".into(), money(hours));
    k.set_values_tx(&sys(ctx), tx, "Task", task, v).await
}

// ───────────────────────────── tasks ─────────────────────────────

pub struct TaskHook;

#[async_trait]
impl DocHook for TaskHook {
    async fn before_validate(&self, hc: &mut HookCtx<'_>, doc: &mut Doc) -> Result<()> {
        let today = hc.ctx.today();
        // The status from the project's workflow; a late one follows the dates both ways.
        if let Some(project) = id(doc, "project")
            && let Some(project) = try_get(hc.kernel, hc.ctx, hc.tx, "Project", project).await?
        {
            let old = match id(doc, "id") {
                Some(t) => try_get(hc.kernel, hc.ctx, hc.tx, "Task", t).await?,
                None => None,
            };
            crate::status::resolve(hc.ctx, hc.tx, &project, doc, old.as_ref(), today).await?;
        }
        if s(doc, "status_category") == Some(DONE) {
            set(doc, "progress", money(Decimal::ONE_HUNDRED));
            if s(doc, "completed_on").is_none() {
                set(doc, "completed_on", today.to_string());
            }
        } else {
            set(doc, "completed_on", Value::Null);
        }
        Ok(())
    }

    async fn validate(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        check_task(hc, doc).await
    }

    async fn after_save(&self, hc: &mut HookCtx<'_>, doc: &Doc, old: Option<&Doc>) -> Result<()> {
        let mut projects: Vec<Uuid> = [id(doc, "project"), old.and_then(|o| id(o, "project"))].into_iter().flatten().collect();
        projects.sort();
        projects.dedup();
        for p in projects {
            refresh_project(hc.kernel, hc.ctx, hc.tx, p, None).await?;
        }
        let moved = |f: &str| old.is_some_and(|o| o.get(f) != doc.get(f));
        if moved("exp_start_date") || moved("exp_end_date") {
            crate::schedule::follow(hc, doc).await?;
        }
        // A task that repeats from its completion makes its next in the save that completes it (its row is locked by
        // this save): the task is done and the next exists, or neither.
        let done_now = s(doc, "status_category") == Some(DONE) && old.and_then(|o| s(o, "status_category")) != Some(DONE);
        if done_now && s(doc, "repeat").is_some() && s(doc, "repeat_from") == Some("Completion") {
            crate::planning::next_occurrence(hc.kernel, &sys(hc.ctx), hc.tx, doc, hc.ctx.today()).await?;
        }
        // People newly given the task hear of it (not whoever gave it to them).
        let before = old.map(assignees).unwrap_or_default();
        let me = hc.ctx.email.to_lowercase();
        for email in assignees(doc).into_iter().filter(|u| !before.contains(u) && *u != me) {
            let user: Option<Uuid> = sqlx::query_scalar("select id from app_user where tenant_id = $1 and lower(email) = $2 and is_active")
                .bind(hc.ctx.tenant)
                .bind(&email)
                .fetch_optional(&mut **hc.tx)
                .await?;
            if let (Some(user), Some(task)) = (user, id(doc, "id")) {
                let title = format!("{} was assigned to you", s(doc, "subject").unwrap_or("A task"));
                let default = ferrum_kernel::notify::declared_default(&["inapp", "email"]);
                ferrum_kernel::notify::send_kind(hc.tx, hc.ctx.tenant, user, crate::ASSIGNED, default, &title, None, Some("Task"), Some(task)).await?;
            }
        }
        Ok(())
    }

    async fn before_delete(&self, hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
        if let Some(inv) = id(doc, "sales_invoice") {
            return Err(Error::invalid(format!("this milestone is invoiced on {}; cancel that invoice first", invoice_number(hc, inv).await?)));
        }
        if let Some(p) = id(doc, "project") {
            refresh_project(hc.kernel, hc.ctx, hc.tx, p, id(doc, "id")).await?;
        }
        Ok(())
    }

    async fn action(&self, hc: &mut HookCtx<'_>, name: &str, doc: &Doc, _params: &Value) -> Result<Option<Value>> {
        if name != "make_milestone_invoice" {
            return Ok(None);
        }
        crate::billing::invoice_milestone(hc, doc).await.map(Some)
    }
}

/// A task's assignees' emails, in lower case.
fn assignees(doc: &Doc) -> Vec<String> {
    rows(doc, "assigned_to").iter().filter_map(|r| s(r, "user").map(str::to_lowercase)).collect()
}

pub(crate) async fn invoice_number(hc: &mut HookCtx<'_>, invoice: Uuid) -> Result<String> {
    let n: Option<Option<String>> = sqlx::query_scalar("select number from e_sales_invoice where tenant_id = $1 and id = $2")
        .bind(hc.ctx.tenant)
        .bind(invoice)
        .fetch_optional(&mut **hc.tx)
        .await?;
    Ok(n.flatten().unwrap_or_else(|| invoice.to_string()))
}

/// `id → (label, status name, status category)` of tasks.
async fn task_states(tx: &mut Tx, tenant: Uuid, ids: &[Uuid]) -> Result<HashMap<Uuid, (String, String, String)>> {
    let found: Vec<(Uuid, Option<String>, Option<String>, Option<String>, Option<String>)> =
        sqlx::query_as("select id, number, subject, status, status_category from e_task where tenant_id = $1 and id = any($2)")
            .bind(tenant)
            .bind(ids)
            .fetch_all(&mut **tx)
            .await?;
    Ok(found.into_iter().map(|(i, n, subj, st, cat)| (i, (task_label(n, subj), st.unwrap_or_default(), cat.unwrap_or_default()))).collect())
}

/// The dependency edges reachable from `deps` (excluding `task`'s own, which are being replaced),
/// checked for a path back to `task`.
async fn find_cycle(tx: &mut Tx, tenant: Uuid, task: Uuid, deps: &[Uuid]) -> Result<Option<Vec<Uuid>>> {
    let edges: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "with recursive reach(id) as ( \
           select unnest($2::uuid[]) \
           union select d.task from e_task__depends_on d join reach r on d.parent_id = r.id \
           where d.tenant_id = $1 and r.id <> $3 and d.task is not null) \
         select d.parent_id, d.task from e_task__depends_on d \
         where d.tenant_id = $1 and d.parent_id <> $3 and d.task is not null and d.parent_id in (select id from reach)",
    )
    .bind(tenant)
    .bind(deps)
    .bind(task)
    .fetch_all(&mut **tx)
    .await?;
    let mut graph: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (from, to) in edges {
        graph.entry(from).or_default().push(to);
    }
    Ok(dependency_cycle(task, deps, &graph))
}

async fn check_task(hc: &mut HookCtx<'_>, doc: &Doc) -> Result<()> {
    let tid = id(doc, "id").ok_or_else(|| Error::internal("task without id"))?;
    let tenant = hc.ctx.tenant;
    // Who may change the task (creator, assignee, manager) is the kernel's `owner_fields` check.
    let old = try_get(hc.kernel, hc.ctx, hc.tx, "Task", tid).await?;
    let assignees = |d: &Doc| -> Vec<String> { rows(d, "assigned_to").iter().filter_map(|r| s(r, "user").map(str::to_lowercase)).collect() };
    let project_id = id(doc, "project").ok_or_else(|| Error::field("project", "is required"))?;
    let project = try_get(hc.kernel, hc.ctx, hc.tx, "Project", project_id).await?.ok_or_else(|| Error::field("project", "does not exist"))?;
    let moved_from = old.as_ref().and_then(|o| id(o, "project")).filter(|p| *p != project_id);
    let mut projects = vec![project.clone()];
    if let Some(p) = moved_from {
        projects.push(get(hc.kernel, hc.ctx, hc.tx, "Project", p).await?);
    }
    for p in &projects {
        if let Some(st) = s(p, "status").filter(|st| CLOSED_PROJECT.contains(st)) {
            return Err(Error::field("project", format!("project {} is {}; reopen it to change its tasks", label(p), st.to_lowercase())));
        }
    }
    let status = s(doc, "status").unwrap_or_default();
    let category = s(doc, "status_category").unwrap_or_default();
    let moved_status = old.as_ref().is_none_or(|o| s(o, "status") != Some(status));
    let was_done = old.as_ref().and_then(|o| s(o, "status_category")) == Some(DONE);
    let mut errors = Vec::new();

    if let Some(parent) = id(doc, "parent_task") {
        match try_get(hc.kernel, hc.ctx, hc.tx, "Task", parent).await? {
            None => errors.push(FieldError::new("parent_task", "does not exist")),
            Some(p) if id(&p, "project") != Some(project_id) => errors.push(FieldError::new("parent_task", "belongs to another project")),
            _ => {}
        }
    }

    // A repeat lands on each weekday once, and one counted from the due date needs a due date.
    let mut weekdays = Vec::new();
    for (i, r) in rows(doc, "repeat_weekdays").iter().enumerate() {
        if let Some(w) = s(r, "weekday") {
            if weekdays.contains(&w.to_string()) {
                errors.push(FieldError::new("weekday", "is listed twice").in_row("repeat_weekdays", i));
            }
            weekdays.push(w.to_string());
        }
    }
    if s(doc, "repeat").is_some() && s(doc, "repeat_from") != Some("Completion") && s(doc, "exp_end_date").is_none() {
        errors.push(FieldError::new("exp_end_date", "is needed for a task that repeats from its due date"));
    }

    // A task's sprint is of its project, and a closed sprint takes no task (one may be taken out of it).
    if hc.ctx.schema.entity("Sprint").is_some()
        && let Some(sprint) = id(doc, "sprint")
    {
        let found: Option<(Option<Uuid>, Option<String>)> = sqlx::query_as("select project, state from e_sprint where tenant_id = $1 and id = $2")
            .bind(tenant)
            .bind(sprint)
            .fetch_optional(&mut **hc.tx)
            .await?;
        let moved_in = old.as_ref().is_none_or(|o| id(o, "sprint") != Some(sprint));
        match found {
            None => errors.push(FieldError::new("sprint", "does not exist")),
            Some((p, _)) if p != Some(project_id) => errors.push(FieldError::new("sprint", "belongs to another project")),
            Some((_, state)) if moved_in && state.as_deref() == Some("Closed") => {
                errors.push(FieldError::new("sprint", "is closed; plan the task in another sprint"))
            }
            _ => {}
        }
    }

    // Dependencies: no self-reference, no duplicates, no cycle anywhere in the graph, and no
    // start before every dependency is completed.
    let deps: Vec<Uuid> = rows(doc, "depends_on").iter().filter_map(|r| id(r, "task")).collect();
    for (i, dep) in deps.iter().enumerate() {
        if *dep == tid {
            errors.push(FieldError::new("task", "a task cannot depend on itself").in_row("depends_on", i));
        } else if deps[..i].contains(dep) {
            errors.push(FieldError::new("task", "is listed twice").in_row("depends_on", i));
        }
    }
    if errors.is_empty() && !deps.is_empty() {
        let states = task_states(hc.tx, tenant, &deps).await?;
        for (i, dep) in deps.iter().enumerate() {
            if !states.contains_key(dep) {
                errors.push(FieldError::new("task", "does not exist").in_row("depends_on", i));
            }
        }
        if errors.is_empty() {
            // Two concurrent edits could each add one half of a cycle: serialize them per tenant.
            sqlx::query("select pg_advisory_xact_lock(hashtextextended($1, 0))").bind(format!("ferrum:task_deps:{tenant}")).execute(&mut **hc.tx).await?;
            if let Some(cycle) = find_cycle(hc.tx, tenant, tid, &deps).await? {
                let names = task_states(hc.tx, tenant, &cycle).await?;
                let path: Vec<String> =
                    cycle.iter().map(|t| if *t == tid { label(doc) } else { names.get(t).map(|n| n.0.clone()).unwrap_or_else(|| t.to_string()) }).collect();
                errors.push(FieldError::new("depends_on", format!("this would create a dependency cycle: {}", path.join(" → "))));
            }
            // Each dependency's kind says what it holds back: starting (finish to start, start to
            // start) or finishing (finish to finish, start to finish), until the other task is done
            // (… to …, from finish) or has started (from start).
            if moved_status && (STARTED.contains(&category) || category == DONE) {
                let (mut not_done, mut not_started) = (Vec::new(), Vec::new());
                for r in rows(doc, "depends_on") {
                    let Some((l, st, cat)) = id(&r, "task").and_then(|d| states.get(&d)) else { continue };
                    let kind = s(&r, "kind").unwrap_or("Finish to Start");
                    let (holds_start, needs_done) = match kind {
                        "Start to Start" => (true, false),
                        "Finish to Finish" => (false, true),
                        "Start to Finish" => (false, false),
                        _ => (true, true),
                    };
                    if !holds_start && category != DONE {
                        continue;
                    }
                    if needs_done && cat != DONE {
                        not_done.push(format!("{l} ({st})"));
                    } else if !needs_done && !STARTED.contains(&cat.as_str()) {
                        not_started.push(format!("{l} ({st})"));
                    }
                }
                if !not_done.is_empty() {
                    errors.push(FieldError::new("status", format!("cannot be {status} until these tasks are completed: {}", not_done.join(", "))));
                }
                if !not_started.is_empty() {
                    errors.push(FieldError::new("status", format!("cannot be {status} until these tasks have started: {}", not_started.join(", "))));
                }
            }
        }
    }

    // A parent task closes after its sub-tasks.
    if category == DONE && !was_done {
        let open: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
            "select number, subject from e_task where tenant_id = $1 and parent_task = $2 and coalesce(status_category, '') not in ('Done', 'Cancelled') order by number",
        )
        .bind(tenant)
        .bind(tid)
        .fetch_all(&mut **hc.tx)
        .await?;
        if !open.is_empty() {
            let names: Vec<String> = open.into_iter().map(|(n, subj)| task_label(n, subj)).collect();
            errors.push(FieldError::new("status", format!("complete or cancel its sub-tasks first: {}", names.join(", "))));
        }
    }

    // Milestone billing: a share of the contract value, at most 100 % per project, frozen once invoiced.
    let pct = d(doc, "billing_percent");
    if let Some(o) = &old
        && let Some(inv) = id(o, "sales_invoice")
    {
        let number = invoice_number(hc, inv).await?;
        if d(o, "billing_percent") != pct || !b(doc, "is_milestone") || moved_from.is_some() {
            errors.push(FieldError::new("billing_percent", format!("this milestone is invoiced on {number}; cancel that invoice before changing its billing")));
        }
        if category == CANCELLED {
            errors.push(FieldError::new("status", format!("this milestone is invoiced on {number}; cancel that invoice first")));
        }
    }
    if pct > Decimal::ZERO {
        if !b(doc, "is_milestone") {
            errors.push(FieldError::new("billing_percent", "only milestones carry a billing percentage"));
        } else if s(&project, "proj_billing_method") != Some("Fixed Price") {
            errors.push(FieldError::new("billing_percent", "milestone billing applies to Fixed Price projects"));
        } else {
            // Under the project's lock, so two milestones saved at once cannot together pass 100 %.
            lock(hc.tx, "e_project", tenant, &[project_id]).await?;
            let others: Decimal = sqlx::query_scalar(
                "select coalesce(sum(billing_percent), 0) from e_task where tenant_id = $1 and project = $2 and id <> $3 and is_milestone and status_category is distinct from 'Cancelled'",
            )
            .bind(tenant)
            .bind(project_id)
            .bind(tid)
            .fetch_one(&mut **hc.tx)
            .await?;
            if others + pct > Decimal::ONE_HUNDRED {
                errors.push(FieldError::new(
                    "billing_percent",
                    format!("the project's milestones would bill {}% of the contract value; at most 100% can be billed", (others + pct).normalize()),
                ));
            }
        }
    }

    // A task carries its booked time and sub-tasks with it, so it stays in its project once used.
    if let Some(o) = &old
        && moved_from.is_some()
    {
        let children: i64 =
            sqlx::query_scalar("select count(*) from e_task where tenant_id = $1 and parent_task = $2").bind(tenant).bind(tid).fetch_one(&mut **hc.tx).await?;
        if d(o, "actual_hours") > Decimal::ZERO || children > 0 {
            errors.push(FieldError::new("project", "time or sub-tasks are booked on this task, so it cannot move to another project"));
        }
    }

    // Assignees: each once, and (when newly added) a user of this tenant.
    let emails = assignees(doc);
    let before = old.as_ref().map(assignees).unwrap_or_default();
    let added: Vec<String> = emails.iter().filter(|e| !before.contains(e)).cloned().collect();
    let unknown = unknown_users(hc.tx, tenant, &added).await?;
    for (i, e) in emails.iter().enumerate() {
        if emails[..i].contains(e) {
            errors.push(FieldError::new("user", "is assigned twice").in_row("assigned_to", i));
        } else if unknown.contains(e) {
            errors.push(FieldError::new("user", "no user has this email").in_row("assigned_to", i));
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(Error::Validation(errors)) }
}
