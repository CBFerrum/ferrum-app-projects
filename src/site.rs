//! Projects' endpoints for signed-in people (`/api/app/projects/…`): the open tasks assigned to the
//! caller, for Home's My work (Ferrum docs/plan/apps-ui.md §12.8); a project's tasks with the people
//! on each and what each waits for, for the board and the timeline; and the time logged on a task,
//! for its page.

use async_trait::async_trait;
use ferrum_domain::util::s;
use ferrum_kernel::{Ctx, Error, Filter, Kernel, ListQuery, Op, Result, Site, SiteRequest, SiteResponse};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use uuid::Uuid;

/// Status categories that are no longer anyone's work.
const DONE: &[&str] = crate::logic::CLOSED;

pub struct ProjectsSite;

#[async_trait]
impl Site for ProjectsSite {
    async fn handle(&self, k: &Kernel, req: SiteRequest) -> Result<SiteResponse> {
        // A project's calendar feed is read by its link alone (S2-PJ1); everything else is for people signed in.
        if req.method == "GET"
            && let Some(file) = req.path.trim_matches('/').strip_prefix("feed/")
        {
            return crate::feed::serve(k, &req, file).await;
        }
        let user = req.user.as_ref().ok_or_else(|| Error::Unauthorized("sign in first".into()))?;
        let out = match (req.method.as_str(), req.path.trim_matches('/')) {
            ("GET", "work") => work(k, user).await?,
            ("GET", "tasks") => tasks(k, user, &req.query).await?,
            ("GET", "time") => time(k, user, &req.query).await?,
            _ => return Err(Error::NotFound(format!("projects endpoint {} {}", req.method, req.path))),
        };
        let mut r = SiteResponse::json(200, &out);
        r.headers.push(("cache-control".into(), "no-store".into()));
        Ok(r)
    }
}

/// What the interface draws of a task. A list gives these; the people on a task and what it waits
/// for are child rows, which a list leaves out and only a single record carries.
const TASK_FIELDS: [&str; 19] = [
    "number",
    "subject",
    "project",
    "status",
    "task_status",
    "status_category",
    "priority",
    "exp_start_date",
    "exp_end_date",
    "expected_hours",
    "actual_hours",
    "progress",
    "is_milestone",
    "parent_task",
    "rank",
    "sprint",
    "story_points",
    "backlog_rank",
    "version",
];

/// The most fields a workspace added that the board carries.
const EXTRA_LIMIT: usize = 12;

/// Fields a workspace added to tasks that the board carries: plain ones (text, choice, number, date, tick) marked to
/// show in lists or as filters, not hidden, not already among [`TASK_FIELDS`], that `user` may read; at most twelve.
fn extra_fields(user: &Ctx) -> Vec<String> {
    use ferrum_meta::FieldType::{Check, Data, Date, Decimal, Int, Percent, Select};
    let Some(task) = user.schema.entity("Task") else { return vec![] };
    task.value_fields()
        .filter(|f| (f.in_list || f.in_filter) && !f.hidden && matches!(f.ftype, Data | Select | Int | Decimal | Percent | Date | Check))
        .filter(|f| !TASK_FIELDS.contains(&f.name.as_str()) && user.perms.can_read_field("Task", f))
        .take(EXTRA_LIMIT)
        .map(|f| f.name.clone())
        .collect()
}

/// The most tasks one request returns, the API's own limit for a list.
const TASK_LIMIT: u32 = 500;

/// `GET tasks?project=<id>`: the project's tasks, oldest first, as a list gives them (read with the
/// caller's own rights, so someone who may read only their own tasks gets only those) and, with
/// each, `assigned_to` and `depends_on`: one query each for all of them, not one record at a time.
/// `total` counts every task, so a screen can say when it shows the first of more.
async fn tasks(k: &Kernel, user: &Ctx, query: &Map<String, Value>) -> Result<Value> {
    let project =
        query.get("project").and_then(Value::as_str).and_then(|p| p.parse::<Uuid>().ok()).ok_or_else(|| Error::invalid("project: give the id of a project"))?;
    let q = ListQuery {
        filters: vec![Filter::eq("project", project.to_string())],
        fields: Some(TASK_FIELDS.iter().map(|f| f.to_string()).chain(extra_fields(user)).collect()),
        sort: Some("created_at asc".into()),
        limit: Some(TASK_LIMIT),
        with_count: true,
        ..Default::default()
    };
    let mut page = k.list(user, "Task", &q).await?;
    let ids: Vec<Uuid> = page.rows.iter().filter_map(|r| s(r, "id")?.parse().ok()).collect();
    let mut tx = k.db.tenant_tx(user.tenant).await?;
    let people: Vec<(Uuid, Uuid, Option<String>)> =
        sqlx::query_as("select parent_id, id, \"user\" from e_task__assigned_to where tenant_id = $1 and parent_id = any($2) order by parent_id, idx")
            .bind(user.tenant)
            .bind(&ids)
            .fetch_all(&mut *tx)
            .await?;
    let waits: Vec<(Uuid, Uuid, Option<Uuid>)> =
        sqlx::query_as("select parent_id, id, task from e_task__depends_on where tenant_id = $1 and parent_id = any($2) order by parent_id, idx")
            .bind(user.tenant)
            .bind(&ids)
            .fetch_all(&mut *tx)
            .await?;
    tx.commit().await?;
    let mut rows: HashMap<Uuid, (Vec<Value>, Vec<Value>)> = HashMap::new();
    for (parent, id, who) in people {
        rows.entry(parent).or_default().0.push(json!({"id": id, "user": who}));
    }
    for (parent, id, task) in waits {
        rows.entry(parent).or_default().1.push(json!({"id": id, "task": task}));
    }
    // The assignees come from SQL of this route's own, which no field rule reaches: ask the platform record by record
    // (a rule may hide them on some records and not others, BD-40), only for someone a rule hides them from at all.
    let guarded = user.perms.hidden("Task").is_some_and(|h| h.contains("assigned_to"));
    for row in page.rows.iter_mut() {
        let id = s(row, "id").and_then(|i| i.parse::<Uuid>().ok());
        let (people, waits) = id.and_then(|i| rows.remove(&i)).unwrap_or_default();
        let may = match (guarded, id) {
            (false, _) => true,
            (true, Some(id)) => k.get(user, "Task", id, false).await.is_ok_and(|t| t.contains_key("assigned_to")),
            (true, None) => false,
        };
        if may {
            row.insert("assigned_to".into(), Value::Array(people));
        }
        row.insert("depends_on".into(), Value::Array(waits));
    }
    Ok(json!({"rows": page.rows, "total": page.total}))
}

/// `GET time?task=<id>`: the time logged on a task, line by line, newest first: whose, the day it is on (`day`, a date
/// where the workspace is), when it started (`at`, a moment, when it was logged by the clock), how long and what for. The lines are child rows of timesheets, which a list leaves out. Read with the
/// caller's own rights (someone who may read only their own timesheets gets only the lines in
/// those) and without costs; `docstatus` says whether the timesheet is submitted, which is when
/// the hours count toward the task's.
async fn time(k: &Kernel, user: &Ctx, query: &Map<String, Value>) -> Result<Value> {
    let task = query.get("task").and_then(Value::as_str).and_then(|p| p.parse::<Uuid>().ok()).ok_or_else(|| Error::invalid("task: give the id of a task"))?;
    let q = ListQuery {
        filters: vec![Filter::eq("time_logs.task", task.to_string())],
        fields: Some(vec!["user".into(), "docstatus".into()]),
        limit: Some(TASK_LIMIT),
        ..Default::default()
    };
    let page = k.list(user, "Timesheet", &q).await?;
    let sheets: HashMap<Uuid, (Option<String>, i64)> = page
        .rows
        .iter()
        .filter_map(|r| Some((s(r, "id")?.parse().ok()?, (s(r, "user").map(str::to_string), r.get("docstatus").and_then(Value::as_i64).unwrap_or(0)))))
        .collect();
    let ids: Vec<Uuid> = sheets.keys().copied().collect();
    let mut tx = k.db.tenant_tx(user.tenant).await?;
    let lines: Vec<(Uuid, Option<chrono::NaiveDate>, Option<chrono::DateTime<chrono::Utc>>, Option<String>, Option<String>)> = sqlx::query_as(
        "select parent_id, day, from_time, hours::text, description from e_timesheet__time_logs \
         where tenant_id = $1 and parent_id = any($2) and task = $3 order by day desc nulls last, from_time desc nulls last, idx limit 200",
    )
    .bind(user.tenant)
    .bind(&ids)
    .bind(task)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let logs: Vec<Value> = lines
        .into_iter()
        .filter_map(|(sheet, day, at, hours, what)| {
            let (who, docstatus) = sheets.get(&sheet)?;
            Some(json!({"timesheet": sheet, "user": who, "docstatus": docstatus, "day": day.map(|d| d.to_string()), "at": at.map(|t| t.to_rfc3339()), "hours": hours, "what": what}))
        })
        .collect();
    Ok(json!({"logs": logs}))
}

/// `GET work`: the caller's open tasks, due on their expected end, High and Urgent ones marked;
/// read with the caller's own rights, so someone who may not read tasks gets none.
async fn work(k: &Kernel, user: &Ctx) -> Result<Value> {
    if user.email.is_empty() {
        return Ok(json!({"items": []}));
    }
    let q = ListQuery {
        filters: vec![Filter::eq("assigned_to.user", user.email.to_lowercase()), Filter { field: "status_category".into(), op: Op::NotIn, value: json!(DONE) }],
        sort: Some("exp_end_date asc".into()),
        limit: Some(50),
        with_titles: true,
        ..Default::default()
    };
    let page = match k.list(user, "Task", &q).await {
        Ok(p) => p,
        Err(Error::Forbidden(_)) => return Ok(json!({"items": []})),
        Err(e) => return Err(e),
    };
    let items: Vec<Value> = page
        .rows
        .iter()
        .map(|t| {
            let project = t.get("_titles").and_then(|x| x.get("project")).and_then(Value::as_str).or(s(t, "project"));
            let subtitle = [project, s(t, "status").filter(|st| *st != "Open")].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            json!({
                "title": s(t, "subject").unwrap_or("Task"),
                "subtitle": subtitle,
                "url": format!("/open/Task/{}", s(t, "id").unwrap_or_default()),
                "due": s(t, "exp_end_date"),
                "priority": matches!(s(t, "priority"), Some("High" | "Urgent")).then_some("High"),
                "updated_at": s(t, "updated_at"),
            })
        })
        .collect();
    Ok(json!({"items": items}))
}
