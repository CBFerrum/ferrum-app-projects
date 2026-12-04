//! The rows Projects closes in the gap program, one section per slice, against a real PostgreSQL
//! (`FERRUM_PROJECTS6_TEST_DATABASE_URL`, default `postgres://ferrum:ferrum@localhost:5432/ferrum_projects6_test`).
//! The database is reset first.

use chrono::{Datelike, Duration, Utc};
use ferrum_kernel::tenant::NewTenant;
use ferrum_kernel::{Ctx, Db, DbConfig, Doc, Error, HookRegistry, Kernel, KernelSettings, ListQuery, Result};
use ferrum_meta::Catalog;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use uuid::Uuid;

fn obj(v: Value) -> Doc {
    v.as_object().cloned().unwrap()
}

fn dec(v: &Value) -> Decimal {
    match v {
        Value::String(s) => Decimal::from_str(s).unwrap_or_else(|_| panic!("not a decimal: {s}")),
        Value::Number(n) => Decimal::from_str(&n.to_string()).unwrap(),
        Value::Null => Decimal::ZERO,
        other => panic!("not a decimal: {other}"),
    }
}

fn n(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn uid(doc: &Doc) -> Uuid {
    doc["id"].as_str().unwrap().parse().unwrap()
}

fn field_error<T: std::fmt::Debug>(r: &Result<T>, field: &str, needle: &str) -> bool {
    matches!(r, Err(Error::Validation(e)) if e.iter().any(|f| f.field == field && f.message.contains(needle)))
}

fn denied<T: std::fmt::Debug>(r: &Result<T>) -> bool {
    matches!(r, Err(Error::Forbidden(_)) | Err(Error::NotFound(_)))
}

async fn fresh_kernel() -> Arc<Kernel> {
    let url = std::env::var("FERRUM_PROJECTS6_TEST_DATABASE_URL").unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum_projects6_test".into());
    let db = Db::connect(DbConfig { url: url.clone(), max_connections: 10, ..Default::default() }).await.expect("connect");
    sqlx::raw_sql("drop schema if exists vault cascade; drop schema if exists public cascade; create schema public;").execute(&db.pool).await.expect("reset");
    // The vault holds a connection's secrets (S14-5): opened as a server opens it, Argon2id kept cheap for tests.
    let opener = ferrum_kernel::vault::Opener {
        database_url: url.clone(),
        file: "/nonexistent/root.key".into(),
        kdf: ferrum_kernel::vault::Kdf { m_kib: 64, t: 1, p: 1 },
        ..Default::default()
    };
    ferrum_kernel::vault::open(&db, opener, false).await.expect("the vault");
    let mut packages = ferrum_domain::packages().expect("platform packages");
    packages.extend(ferrum_app_erp::packages().expect("ERP's packages"));
    packages.extend(ferrum_app_projects::packages().expect("app packages"));
    let studio_pkgs: Vec<String> = ferrum_studio::packages().expect("Studio's packages").iter().map(|p| p.name().to_string()).collect();
    packages.extend(ferrum_studio::packages().expect("Studio's packages"));
    let catalog = Catalog::from_packages(packages).expect("catalog");
    let mut hooks = HookRegistry::default();
    ferrum_domain::register(&mut hooks);
    hooks.app("erp", &[], ferrum_app_erp::register);
    hooks.app("studio", &studio_pkgs, ferrum_studio::register).own("studio", &studio_pkgs);
    ferrum_app_projects::register(&mut hooks);
    for source in ferrum_app_projects::reports() {
        ferrum_domain::reports::add_source(source);
    }
    let k = Kernel::boot(db, catalog, hooks, KernelSettings::default(), None).await.expect("boot");
    ferrum_domain::maintenance(&k).await.expect("domain maintenance");
    k
}

/// One signed-in user driving the kernel API.
struct U {
    k: Arc<Kernel>,
    ctx: Ctx,
}

impl U {
    async fn try_insert(&self, entity: &str, v: Value) -> Result<Doc> {
        self.k.insert(&self.ctx, entity, obj(v)).await
    }
    async fn insert(&self, entity: &str, v: Value) -> Doc {
        self.try_insert(entity, v).await.unwrap_or_else(|e| panic!("insert {entity}: {e:?}"))
    }
    async fn try_update(&self, entity: &str, id: Uuid, v: Value) -> Result<Doc> {
        self.k.update(&self.ctx, entity, id, obj(v), None).await
    }
    async fn update(&self, entity: &str, id: Uuid, v: Value) -> Doc {
        self.try_update(entity, id, v).await.unwrap_or_else(|e| panic!("update {entity}: {e:?}"))
    }
    async fn try_get(&self, entity: &str, id: Uuid) -> Result<Doc> {
        self.k.get(&self.ctx, entity, id, false).await
    }
    async fn get(&self, entity: &str, id: Uuid) -> Doc {
        self.try_get(entity, id).await.unwrap_or_else(|e| panic!("get {entity}: {e:?}"))
    }
    async fn try_action(&self, entity: &str, id: Uuid, action: &str, params: Value) -> Result<Value> {
        self.k.run_action(&self.ctx, entity, id, action, params).await
    }
    async fn action(&self, entity: &str, id: Uuid, action: &str, params: Value) -> Value {
        self.try_action(entity, id, action, params).await.unwrap_or_else(|e| panic!("{entity}.{action}: {e:?}"))
    }
    async fn list(&self, entity: &str, filters: Value) -> Vec<Doc> {
        let q = ListQuery { filters: ferrum_kernel::query::parse_filters(&filters).unwrap(), limit: Some(500), ..Default::default() };
        self.k.list(&self.ctx, entity, &q).await.unwrap_or_else(|e| panic!("list {entity}: {e:?}")).rows
    }
    async fn report(&self, name: &str, params: &[(&str, String)]) -> Result<Value> {
        let p: HashMap<String, String> = params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        ferrum_domain::reports::run(&self.k, &self.ctx, name, &p).await
    }
    async fn find_one(&self, entity: &str, filters: Value) -> Doc {
        let rows = self.list(entity, filters.clone()).await;
        assert_eq!(rows.len(), 1, "{entity} {filters}");
        rows[0].clone()
    }
}

/// The user signed in again, with their roles' rules as they are now.
async fn reload(u: &U) -> U {
    U { k: u.k.clone(), ctx: u.k.load_ctx(u.ctx.tenant, u.ctx.user, None, "it".into()).await.unwrap() }
}

#[test]
fn gaps() {
    // Same runtime shape as the server: unoptimized async hook chains need more than 2 MiB.
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().thread_stack_size(16 << 20).build().unwrap();
    rt.block_on(async { tokio::spawn(scenario()).await.unwrap() });
}

struct World {
    admin: U,
    users: HashMap<&'static str, U>,
    cid: String,
    globex: String,
}

async fn world() -> World {
    let k = fresh_kernel().await;
    let tenant = k
        .create_tenant(NewTenant {
            slug: "acme".into(),
            name: "Acme Consulting".into(),
            admin_email: "admin@acme.test".into(),
            admin_password: "Correct-Horse-9".into(),
            admin_name: None,
            packages: vec!["projects".into(), "projects_erp".into(), "studio".into()],
            settings: Some(json!({"fiscal_year_start_month": 4})),
        })
        .await
        .expect("tenant");
    let session = k.login("acme", "admin@acme.test", "Correct-Horse-9").await.expect("login");
    let admin = U { k: k.clone(), ctx: k.load_ctx(tenant, session.user, Some(session.token_version), "it".into()).await.expect("ctx") };
    let mut users = HashMap::new();
    for (email, role) in [
        ("pm", "Projects Manager"),
        ("lead", "Projects User"),
        ("mia", "Projects User"),
        ("vic", "Projects User"),
        ("nora", "Projects User"),
        ("boss", "Projects User"),
    ] {
        let id = k.create_user(&admin.ctx, &format!("{email}@acme.test"), email, Some("Correct-Horse-9"), &[role.into()], false).await.expect("user");
        users.insert(email, U { k: k.clone(), ctx: k.load_ctx(tenant, id, None, "it".into()).await.expect("user ctx") });
    }
    let inr = admin.find_one("Currency", json!({"code": "INR"})).await;
    let company = admin.insert("Company", json!({"company_name": "Acme Consulting Pvt Ltd", "abbr": "AC", "default_currency": inr["id"]})).await;
    let cid = uid(&company).to_string();
    let globex = uid(&admin.insert("Customer", json!({"customer_name": "Globex"})).await).to_string();
    World { admin, users, cid, globex }
}

async fn scenario() {
    let w = world().await;
    baselines(&w).await;
    earned_value(&w).await;
    health(&w).await;
    sprints(&w).await;
    repeating(&w).await;
    added_fields_reach_the_board(&w).await;
    shipped_automations(&w).await;
    import_check(&w).await;
    import_run(&w).await;
    code_changes(&w).await;
    a_status_change_is_queued_for_the_projects_channel(&w).await;
    a_projects_feed(&w).await;
    an_email_route_makes_a_task(&w).await;
    portfolio_dashboard(&w).await;
}

/// A key for one effect, through the gate as an agent asks.
fn invocation(capability: &str, input: Value, key: &str) -> ferrum_kernel::capability::Invocation {
    ferrum_kernel::capability::Invocation::new(capability, input).key(key)
}

/// PRJ-01: a baseline, set when someone who may change the project wants one, keeps the plan's figures and each
/// task's dates and hours as they stood; it never moves and is never edited.
async fn baselines(w: &World) {
    let (pm, lead, vic, nora) = (&w.users["pm"], &reload(&w.users["lead"]).await, &reload(&w.users["vic"]).await, &reload(&w.users["nora"]).await);
    let k = &pm.k;
    let start = chrono::NaiveDate::from_ymd_opt(2027, 1, 4).unwrap();
    let day = |n: i64| (start + Duration::days(n)).to_string();
    let launch = uid(&pm
        .insert(
            "Project",
            json!({"project_name": "Launch", "company": w.cid, "customer": w.globex, "start_date": day(0), "end_date": day(30), "proj_estimated_hours": "100",
                   "proj_estimated_cost": "5000", "budget": "6000",
                   "proj_members": [{"person": "lead@acme.test", "project_role": "Manager"}, {"person": "vic@acme.test", "project_role": "Viewer"}]}),
        )
        .await);
    let task = |subject: &str, from: i64, to: i64, more: Value| {
        let mut t = json!({"subject": subject, "project": launch.to_string(), "exp_start_date": day(from), "exp_end_date": day(to), "expected_hours": "8"});
        t.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        t
    };
    let plan = uid(&pm.insert("Task", task("Plan", 0, 4, json!({}))).await);
    let build = uid(&pm.insert("Task", task("Build", 5, 20, json!({}))).await);
    let wire = uid(&pm.insert("Task", task("Wire", 5, 10, json!({"parent_task": build.to_string()}))).await);
    let dropped = uid(&pm.insert("Task", task("Dropped", 0, 2, json!({}))).await);
    pm.update("Task", dropped, json!({"status": "Cancelled"})).await;

    // a_baseline_keeps_the_plan
    let set = lead.action("Project", launch, "set_baseline", json!({"name": "Kick-off"})).await;
    assert_eq!((set["entity"].clone(), set["tasks"].clone()), (json!("ProjectBaseline"), json!(3)), "{set}");
    let kickoff: Uuid = set["id"].as_str().unwrap().parse().unwrap();
    let b = pm.get("ProjectBaseline", kickoff).await;
    assert_eq!(
        (b["baseline_name"].clone(), b["project"].clone(), b["taken_by"].clone(), b["taken_on"].clone(), b["start_date"].clone(), b["end_date"].clone()),
        (json!("Kick-off"), json!(launch.to_string()), json!("lead@acme.test"), json!(Utc::now().date_naive().to_string()), json!(day(0)), json!(day(30)))
    );
    assert_eq!(
        (dec(&b["estimated_hours"]), dec(&b["estimated_cost"]), dec(&b["budget"]), b["contract_value"].clone()),
        (n("100"), n("5000"), n("6000"), Value::Null)
    );
    let line = |b: &Doc, t: Uuid| b["tasks"].as_array().unwrap().iter().find(|l| l["task"] == json!(t.to_string())).cloned();
    assert!(line(&b, dropped).is_none(), "a cancelled task is not planned");
    for (t, from, to) in [(plan, 0, 4), (build, 5, 20), (wire, 5, 10)] {
        let l = line(&b, t).unwrap_or_else(|| panic!("a line for {t}: {b:?}"));
        assert_eq!((l["exp_start_date"].clone(), l["exp_end_date"].clone(), dec(&l["expected_hours"])), (json!(day(from)), json!(day(to)), n("8")));
        assert_eq!(l["has_subtasks"], json!(t == build), "{l}");
    }

    // a_baseline_does_not_move
    pm.update("Task", plan, json!({"exp_start_date": day(2), "exp_end_date": day(8)})).await;
    let b = pm.get("ProjectBaseline", kickoff).await;
    assert_eq!(line(&b, plan).unwrap()["exp_end_date"], json!(day(4)), "the plan as it stood");

    // a_name_is_used_once
    let r = lead.try_action("Project", launch, "set_baseline", json!({"name": "Kick-off"})).await;
    assert!(matches!(r, Err(Error::Conflict(_))), "{r:?}");
    let r = lead.try_action("Project", launch, "set_baseline", json!({"name": "   "})).await;
    assert!(field_error(&r, "name", ""), "a name is asked for: {r:?}");
    lead.action("Project", launch, "set_baseline", json!({"name": "Week 2"})).await;

    // the_same_key_makes_one
    let ask = || invocation("projects.project.set_baseline", json!({"id": launch.to_string(), "params": {"name": "Agent"}}), "b:1");
    let first = k.invoke(&lead.ctx, ask()).await.expect("set");
    let again = k.invoke(&lead.ctx, ask()).await.expect("answered");
    assert!(!first.repeated && again.repeated);
    assert_eq!(pm.list("ProjectBaseline", json!({"baseline_name": "Agent"})).await.len(), 1);
    let r = k
        .invoke(
            &lead.ctx,
            ferrum_kernel::capability::Invocation::new("projects.project.set_baseline", json!({"id": launch.to_string(), "params": {"name": "No key"}})),
        )
        .await;
    assert_eq!(r.as_ref().map_err(Error::code).unwrap_err(), "schema_invalid", "no key, no baseline: {r:?}");
    assert!(pm.list("ProjectBaseline", json!({"baseline_name": "No key"})).await.is_empty());

    // only_who_may_change_the_project
    assert!(denied(&vic.try_action("Project", launch, "set_baseline", json!({"name": "Viewer's"})).await), "a viewer changes nothing");
    for who in [pm, lead] {
        let r = who.try_insert("ProjectBaseline", json!({"baseline_name": "By hand", "project": launch.to_string()})).await;
        assert!(matches!(r, Err(Error::Forbidden(_))), "nobody makes one by hand: {r:?}");
        let r = who.try_update("ProjectBaseline", kickoff, json!({"baseline_name": "Renamed"})).await;
        assert!(matches!(r, Err(Error::Forbidden(_))), "nor edits one: {r:?}");
    }

    // privacy_follows
    assert_eq!(nora.list("ProjectBaseline", json!({"project": launch.to_string()})).await.len(), 3, "an open project's baselines");
    pm.update("Project", launch, json!({"proj_private": true})).await;
    assert!(nora.list("ProjectBaseline", json!({"project": launch.to_string()})).await.is_empty(), "made private, it takes its baselines");
    assert!(denied(&nora.try_get("ProjectBaseline", kickoff).await));
    assert_eq!(vic.list("ProjectBaseline", json!({"project": launch.to_string()})).await.len(), 3, "its team still reads them");

    // a_deleted_task_stays_on_the_baseline
    k.delete(&pm.ctx, "Task", plan, None).await.expect("delete the task");
    let b = pm.get("ProjectBaseline", kickoff).await;
    let gone = b["tasks"].as_array().unwrap().iter().find(|l| l["subject"] == json!("Plan")).cloned().expect("its line stays");
    assert_eq!((gone["task"].clone(), gone["exp_end_date"].clone()), (Value::Null, json!(day(4))));

    // the_first_approved_change_takes_one
    let changed = uid(&pm.insert("Project", json!({"project_name": "Changed", "company": w.cid, "start_date": day(0), "end_date": day(30)})).await);
    let t = uid(&pm.insert("Task", json!({"subject": "Survey", "project": changed.to_string(), "exp_start_date": day(1), "exp_end_date": day(3)})).await);
    let raise = |title: &str| {
        let title = title.to_string();
        async move {
            let cr = uid(&pm.insert("ChangeRequest", json!({"title": title, "project": changed.to_string(), "reason": "Asked", "days_impact": 5})).await);
            pm.k.submit(&pm.ctx, "ChangeRequest", cr, None).await.expect("submit");
            w.admin.action("ChangeRequest", cr, "approve", json!({})).await;
            pm.get("ChangeRequest", cr).await
        }
    };
    let cr = raise("More rooms").await;
    let all = pm.list("ProjectBaseline", json!({"project": changed.to_string()})).await;
    assert_eq!(all.len(), 1, "{all:?}");
    let name = format!("{} More rooms", cr["number"].as_str().unwrap());
    assert_eq!(all[0]["baseline_name"], json!(name));
    let b = pm.get("ProjectBaseline", uid(&all[0])).await;
    assert_eq!((b["end_date"].clone(), line(&b, t).unwrap()["exp_end_date"].clone()), (json!(day(30)), json!(day(3))), "as it was before the change");
    let p = pm.get("Project", changed).await;
    assert_eq!((p["proj_baseline_end_date"].clone(), p["end_date"].clone()), (json!(day(30)), json!(day(35))), "the five figures as before");
    raise("Fewer rooms").await;
    assert_eq!(pm.list("ProjectBaseline", json!({"project": changed.to_string()})).await.len(), 1, "a second change adds none");
}

/// PRJ-08: earned value as of today, per project the caller may read, for those who may see costs: planned value from
/// the latest baseline's tasks, earned value from % complete, actual cost from submitted time and the ledger.
async fn earned_value(w: &World) {
    let (admin, pm, mia) = (&w.admin, &w.users["pm"], &reload(&w.users["mia"]).await);
    let k = &pm.k;
    let today = Utc::now().date_naive();
    let day = |n: i64| (today + Duration::days(n)).to_string();
    let co = ("company", w.cid.clone());
    let row = |r: &Value, name: &str| r["rows"].as_array().unwrap().iter().find(|x| x["project"].as_str().is_some_and(|p| p.ends_with(name))).cloned();
    // Time is submitted straight away here.
    let off: ferrum_kernel::customize::NewCustomization =
        serde_json::from_value(json!({"entity": "Timesheet", "op": {"op": "set_approval", "on": "submit", "approval": null}})).unwrap();
    k.batch_customizations(&admin.ctx, vec![off], false).await.map_err(|(_, e)| e).expect("approval off");
    let survey = pm.insert("ActivityType", json!({"activity_type": "Survey", "costing_rate": "600"})).await["id"].clone();

    // earned_value_adds_up: 10,000 to spend; half the plan due and done; 6,000 spent.
    let ev = uid(&pm
        .insert("Project", json!({"project_name": "Earned", "company": w.cid, "proj_estimated_cost": "10000", "start_date": day(-5), "end_date": day(6)}))
        .await);
    let first = uid(&pm
        .insert("Task", json!({"subject": "Dig", "project": ev.to_string(), "expected_hours": "10", "exp_start_date": day(-5), "exp_end_date": day(-1)}))
        .await);
    pm.insert("Task", json!({"subject": "Pour", "project": ev.to_string(), "expected_hours": "10", "exp_start_date": day(1), "exp_end_date": day(6)})).await;
    pm.action("Project", ev, "set_baseline", json!({"name": "Plan"})).await;
    pm.update("Task", first, json!({"status": "Completed"})).await;
    let sheet = pm
        .insert("Timesheet", json!({"company": w.cid, "time_logs": [{"activity_type": survey, "project": ev.to_string(), "day": day(-1), "hours": "10"}]}))
        .await;
    pm.k.submit(&pm.ctx, "Timesheet", uid(&sheet), None).await.expect("time submitted");
    let r = pm.report("earned_value", std::slice::from_ref(&co)).await.expect("earned value");
    let e = row(&r, "Earned").unwrap_or_else(|| panic!("{r}"));
    let figures: Vec<Decimal> = [
        "budget_at_completion",
        "planned_value",
        "earned_value",
        "actual_cost",
        "schedule_variance",
        "cost_variance",
        "schedule_index",
        "cost_index",
        "estimate_at_completion",
    ]
    .iter()
    .map(|f| dec(&e[*f]))
    .collect();
    assert_eq!(figures, [n("10000"), n("5000"), n("5000"), n("6000"), n("0"), n("-1000"), n("1"), n("0.83"), n("12000")], "{e}");
    assert_eq!((e["baseline"].clone(), r["meta"]["as_of"].clone()), (json!("Plan"), json!(today.to_string())));

    // without_a_baseline_the_cost_side_is_there
    let plain = uid(&pm.insert("Project", json!({"project_name": "Unplanned", "company": w.cid, "proj_estimated_cost": "8000"})).await);
    let done = uid(&pm.insert("Task", json!({"subject": "Half", "project": plain.to_string(), "expected_hours": "5"})).await);
    pm.insert("Task", json!({"subject": "Other half", "project": plain.to_string(), "expected_hours": "5"})).await;
    pm.update("Task", done, json!({"status": "Completed"})).await;
    let r = pm.report("earned_value", std::slice::from_ref(&co)).await.expect("earned value");
    let u = row(&r, "Unplanned").unwrap_or_else(|| panic!("{r}"));
    for f in ["baseline", "planned_value", "schedule_variance", "schedule_index"] {
        assert!(u[f].is_null(), "{f}: {u}");
    }
    assert_eq!(
        (dec(&u["budget_at_completion"]), dec(&u["earned_value"]), dec(&u["actual_cost"]), dec(&u["cost_variance"])),
        (n("8000"), n("4000"), n("0"), n("4000")),
        "{u}"
    );

    // without_cost_or_progress_cells_are_empty
    pm.insert("Project", json!({"project_name": "Idle", "company": w.cid, "proj_estimated_cost": "3000"})).await;
    let r = pm.report("earned_value", std::slice::from_ref(&co)).await.expect("earned value");
    let i = row(&r, "Idle").unwrap_or_else(|| panic!("{r}"));
    assert!(i["cost_index"].is_null() && i["estimate_at_completion"].is_null(), "{i}");
    assert!(u["cost_index"].is_null() && u["estimate_at_completion"].is_null(), "nothing spent: {u}");

    // costs_are_gated
    let r = mia.report("earned_value", std::slice::from_ref(&co)).await;
    assert!(matches!(r, Err(Error::Forbidden(_))), "{r:?}");

    // only_readable_projects: a role that sees costs and reads open projects only.
    let rule = |v: Value| serde_json::from_value::<ferrum_meta::PermissionDef>(v).unwrap();
    for r in [
        json!({"entity": "Project", "read": true, "where": {"proj_private": false}}),
        json!({"entity": "TimesheetDetail", "read": true, "read_groups": ["costing"]}),
        json!({"entity": "Timesheet", "read": true}),
    ] {
        k.set_role_permission(&admin.ctx, "Cost Reader", &rule(r)).await.expect("rule");
    }
    let reader = k.create_user(&admin.ctx, "costs@acme.test", "costs", Some("Correct-Horse-9"), &["Cost Reader".into()], false).await.expect("user");
    let reader = U { k: k.clone(), ctx: k.load_ctx(admin.ctx.tenant, reader, None, "it".into()).await.expect("ctx") };
    pm.update("Project", plain, json!({"proj_private": true})).await;
    let r = reader.report("earned_value", std::slice::from_ref(&co)).await.expect("the reader's earned value");
    assert!(row(&r, "Earned").is_some() && row(&r, "Unplanned").is_none(), "only what they may read: {r}");

    // templates_are_left_out
    pm.action("Project", ev, "save_as_template", json!({"template_name": "Earned Kit"})).await;
    let r = pm.report("earned_value", std::slice::from_ref(&co)).await.expect("earned value");
    assert!(row(&r, "Earned Kit").is_none(), "{r}");
}

/// PRJ-11: status updates with a health rating. The project shows its latest update's rating and day, worked out
/// again under its lock whenever an update is saved or deleted; its managers post them.
async fn health(w: &World) {
    let (pm, lead, mia, nora, boss) =
        (&w.users["pm"], &reload(&w.users["lead"]).await, &reload(&w.users["mia"]).await, &reload(&w.users["nora"]).await, &reload(&w.users["boss"]).await);
    let k = &pm.k;
    let today = Utc::now().date_naive();
    let day = |n: i64| (today + Duration::days(n)).to_string();
    let project = uid(&pm
        .insert(
            "Project",
            json!({"project_name": "Health", "company": w.cid, "proj_private": true, "proj_project_manager": "boss@acme.test",
                   "proj_members": [{"person": "lead@acme.test", "project_role": "Manager"}, {"person": "mia@acme.test", "project_role": "Member"}]}),
        )
        .await);
    let post = |who: &U, health: &str, on: String| {
        let body = json!({"project": project.to_string(), "health": health, "on_date": on, "summary": "How it goes"});
        let (k, ctx) = (who.k.clone(), who.ctx.clone());
        async move { k.insert(&ctx, "ProjectUpdate", obj(body)).await }
    };
    let state = || async {
        let p = pm.get("Project", project).await;
        (p["proj_health"].clone(), p["proj_health_on"].clone())
    };

    // the_latest_update_is_the_projects_health
    let yesterday = uid(&post(lead, "At Risk", day(-1)).await.expect("the team's manager posts"));
    let latest = uid(&post(boss, "On Track", day(0)).await.expect("the project's manager posts"));
    assert_eq!(state().await, (json!("On Track"), json!(day(0))));
    // an_older_update_does_not_win
    let older = uid(&post(lead, "Off Track", day(-2)).await.expect("posted"));
    assert_eq!(state().await, (json!("On Track"), json!(day(0))));
    // editing_and_deleting_follow
    boss.update("ProjectUpdate", latest, json!({"health": "Off Track"})).await;
    assert_eq!(state().await, (json!("Off Track"), json!(day(0))));
    k.delete(&boss.ctx, "ProjectUpdate", latest, None).await.expect("deleted");
    assert_eq!(state().await, (json!("At Risk"), json!(day(-1))));
    for u in [yesterday, older] {
        k.delete(&pm.ctx, "ProjectUpdate", u, None).await.expect("deleted");
    }
    assert_eq!(state().await, (Value::Null, Value::Null), "none left");

    // two_at_once
    let (a, b) = tokio::join!(post(lead, "At Risk", day(0)), post(boss, "On Track", day(0)));
    let both = [uid(&a.expect("one")), uid(&b.expect("other"))];
    // The later of the two as the database orders them (to the microsecond; a record shows milliseconds).
    let mut tx = k.db.tenant_tx(w.admin.ctx.tenant).await.unwrap();
    let later: String =
        sqlx::query_scalar("select health from e_project_update where tenant_id = $1 and id = any($2) order by created_at desc, id desc limit 1")
            .bind(w.admin.ctx.tenant)
            .bind(&both[..])
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(state().await.0, json!(later));

    // who_may_post
    for who in [mia, nora] {
        let r = post(who, "On Track", day(0)).await;
        assert!(matches!(r, Err(Error::Forbidden(_))), "{r:?}");
    }
    assert_eq!(mia.list("ProjectUpdate", json!({"project": project.to_string()})).await.len(), 2, "a member reads them");
    assert!(nora.list("ProjectUpdate", json!({"project": project.to_string()})).await.is_empty(), "an outsider reads none of a private project's");

    // the_author_is_the_poster
    let mut body = json!({"project": project.to_string(), "health": "On Track", "on_date": day(0), "summary": "Mine"});
    body["author"] = json!("boss@acme.test");
    let mine = lead.insert("ProjectUpdate", body).await;
    assert_eq!(mine["author"], json!("lead@acme.test"));

    // an_update_stays_with_its_project, not_on_a_template, not_in_the_future
    let other = uid(&pm.insert("Project", json!({"project_name": "Elsewhere", "company": w.cid})).await);
    let r = pm.try_update("ProjectUpdate", uid(&mine), json!({"project": other.to_string()})).await;
    assert!(field_error(&r, "project", ""), "{r:?}");
    let kit = pm.action("Project", other, "save_as_template", json!({"template_name": "Elsewhere Kit"})).await;
    let r = pm.try_insert("ProjectUpdate", json!({"project": kit["id"], "health": "On Track", "summary": "A plan"})).await;
    assert!(field_error(&r, "project", ""), "{r:?}");
    let r = post(lead, "On Track", day(1)).await;
    assert!(matches!(r, Err(Error::Validation(_))), "{r:?}");
}

/// PRJ-06 (server): sprints of a project, planned, started (one active a project) and closed; closing records what was
/// done and moves what was not to the sprint named or back to the backlog.
async fn sprints(w: &World) {
    let (pm, lead, mia, nora) = (&w.users["pm"], &reload(&w.users["lead"]).await, &reload(&w.users["mia"]).await, &reload(&w.users["nora"]).await);
    let k = &pm.k;
    let today = Utc::now().date_naive();
    let day = |n: i64| (today + Duration::days(n)).to_string();
    let project = |name: &str, private: bool| {
        let body = json!({"project_name": name, "company": w.cid, "proj_private": private,
                          "proj_members": [{"person": "lead@acme.test", "project_role": "Manager"}, {"person": "mia@acme.test", "project_role": "Member"}]});
        async move { uid(&pm.insert("Project", body).await) }
    };
    let sprint = |who: &U, name: &str, project: Uuid| {
        let body = json!({"sprint_name": name, "project": project.to_string(), "start_date": day(0), "end_date": day(13)});
        let (k, ctx) = (who.k.clone(), who.ctx.clone());
        async move { k.insert(&ctx, "Sprint", obj(body)).await }
    };
    let p = project("Sprinting", true).await;
    let s1 = uid(&sprint(lead, "Sprint 1", p).await.expect("a team manager plans a sprint"));
    let s2 = uid(&sprint(lead, "Sprint 2", p).await.expect("and another"));
    assert!(matches!(sprint(mia, "Mia's", p).await, Err(Error::Forbidden(_))), "a member plans none");
    let task = |subject: &str, points: &str, sprint: Uuid| {
        lead.insert("Task", json!({"subject": subject, "project": p.to_string(), "story_points": points, "sprint": sprint.to_string()}))
    };
    let (small, medium, large) = (uid(&task("Small", "3", s1).await), uid(&task("Medium", "5", s1).await), uid(&task("Large", "8", s1).await));
    let state = |s: Uuid| async move { pm.get("Sprint", s).await["state"].clone() };
    let sprint_of = |t: Uuid| async move { pm.get("Task", t).await["sprint"].clone() };

    // a_sprint_is_planned_started_and_closed (with who_may and one_active_sprint on the way)
    assert!(denied(&mia.try_action("Sprint", s1, "start", json!({})).await), "a member starts none");
    let started = lead.action("Sprint", s1, "start", json!({})).await;
    assert_eq!(
        (started["state"].clone(), dec(&started["committed_points"]), started["committed_tasks"].clone()),
        (json!("Active"), n("16"), json!(3)),
        "{started}"
    );
    let r = lead.try_action("Sprint", s2, "start", json!({})).await;
    assert!(matches!(&r, Err(Error::Invalid(m)) if m.contains("Sprint 1")), "one active sprint a project: {r:?}");
    // the_target_is_checked
    let elsewhere = project("Elsewhere", false).await;
    let theirs = uid(&sprint(pm, "Theirs", elsewhere).await.expect("another project's sprint"));
    for target in [s1, theirs] {
        let r = lead.try_action("Sprint", s1, "close", json!({"move_open_to": target.to_string()})).await;
        assert!(field_error(&r, "move_open_to", ""), "{r:?}");
    }
    assert_eq!(state(s1).await, json!("Active"), "nothing changed");
    assert!(denied(&mia.try_action("Sprint", s1, "close", json!({})).await), "a member closes none");
    for t in [small, medium] {
        lead.update("Task", t, json!({"status": "Completed"})).await;
    }
    let closed = lead.action("Sprint", s1, "close", json!({"move_open_to": s2.to_string()})).await;
    assert_eq!(
        (
            closed["state"].clone(),
            dec(&closed["completed_points"]),
            closed["completed_tasks"].clone(),
            closed["carried_over"].clone(),
            closed["moved_to"].clone()
        ),
        (json!("Closed"), n("8"), json!(2), json!(1), json!(s2.to_string())),
        "{closed}"
    );
    assert_eq!(sprint_of(large).await, json!(s2.to_string()));
    assert_eq!(sprint_of(small).await, json!(s1.to_string()), "done work stays where it was done");

    // a_task_keeps_to_its_project
    let r = lead.try_update("Task", large, json!({"sprint": theirs.to_string()})).await;
    assert!(field_error(&r, "sprint", "another project"), "{r:?}");
    let r = lead.try_update("Task", large, json!({"sprint": s1.to_string()})).await;
    assert!(field_error(&r, "sprint", "closed"), "{r:?}");
    lead.update("Task", small, json!({"sprint": null})).await;

    // a_closed_sprint_is_kept
    assert!(matches!(lead.try_update("Sprint", s1, json!({"sprint_name": "Renamed"})).await, Err(Error::Invalid(_))));
    assert!(matches!(k.delete(&lead.ctx, "Sprint", s1, None).await, Err(Error::Invalid(_))));

    // open_tasks_go_back_to_the_backlog (and a closed target is refused first)
    lead.action("Sprint", s2, "start", json!({})).await;
    let r = lead.try_action("Sprint", s2, "close", json!({"move_open_to": s1.to_string()})).await;
    assert!(field_error(&r, "move_open_to", ""), "a closed sprint takes nothing: {r:?}");
    assert_eq!((state(s2).await, sprint_of(large).await), (json!("Active"), json!(s2.to_string())));
    assert!(matches!(k.delete(&lead.ctx, "Sprint", s2, None).await, Err(Error::Invalid(_))), "an active sprint is not deleted");
    let closed = lead.action("Sprint", s2, "close", json!({})).await;
    assert_eq!((closed["carried_over"].clone(), closed["moved_to"].clone()), (json!(1), Value::Null));
    assert_eq!(sprint_of(large).await, Value::Null, "back to the backlog");

    // A planned sprint is deleted, by its project's manager only, and its tasks go back to the backlog.
    let s3 = uid(&sprint(lead, "Sprint 3", p).await.expect("planned"));
    lead.update("Task", large, json!({"sprint": s3.to_string()})).await;
    assert!(denied(&k.delete(&mia.ctx, "Sprint", s3, None).await), "a member deletes none");
    k.delete(&lead.ctx, "Sprint", s3, None).await.expect("a planned sprint is deleted");
    assert_eq!(sprint_of(large).await, Value::Null);
    assert!(nora.list("Sprint", json!({"project": p.to_string()})).await.is_empty(), "an outsider reads no sprint of a private project");

    // two_starts_at_once
    let racing = project("Racing", false).await;
    let (r1, r2) = (uid(&sprint(pm, "One", racing).await.unwrap()), uid(&sprint(pm, "Two", racing).await.unwrap()));
    let (a, b) = tokio::join!(k.run_action(&pm.ctx, "Sprint", r1, "start", json!({})), k.run_action(&pm.ctx, "Sprint", r2, "start", json!({})));
    assert_eq!([a.is_ok(), b.is_ok()].iter().filter(|x| **x).count(), 1, "{a:?} {b:?}");
    assert!(matches!(a.as_ref().err().or(b.as_ref().err()), Some(Error::Invalid(_))), "{a:?} {b:?}");
    let active = pm.list("Sprint", json!({"project": racing.to_string(), "state": "Active"})).await;
    assert_eq!(active.len(), 1);

    // started_once
    let keyed = project("Keyed", false).await;
    let ks = uid(&sprint(pm, "Keyed", keyed).await.unwrap());
    let ask = || invocation("projects.sprint.start", json!({"id": ks.to_string()}), "s:1");
    let first = k.invoke(&pm.ctx, ask()).await.expect("started");
    let again = k.invoke(&pm.ctx, ask()).await.expect("answered");
    assert!(!first.repeated && again.repeated);
    assert!(pm.try_action("Sprint", ks, "start", json!({})).await.is_err(), "without a key, a started sprint is not started again");
    let ks2 = uid(&sprint(pm, "Keyed 2", keyed).await.unwrap());
    let r = k.invoke(&pm.ctx, ferrum_kernel::capability::Invocation::new("projects.sprint.start", json!({"id": ks2.to_string()}))).await;
    assert_eq!(r.as_ref().map_err(Error::code).unwrap_err(), "schema_invalid", "no key, no start: {r:?}");
    assert_eq!(pm.get("Sprint", ks2).await["state"], json!("Planned"));

    // closed_once
    let ask = || invocation("projects.sprint.close", json!({"id": ks.to_string(), "params": {"move_open_to": ks2.to_string()}}), "s:2");
    let first = k.invoke(&pm.ctx, ask()).await.expect("closed");
    let again = k.invoke(&pm.ctx, ask()).await.expect("answered");
    assert!(!first.repeated && again.repeated);
    assert_eq!(first.result["state"], json!("Closed"));
    assert_eq!(first.result["moved_to"], json!(ks2.to_string()));
    let r = k.invoke(&pm.ctx, ferrum_kernel::capability::Invocation::new("projects.sprint.close", json!({"id": ks2.to_string()}))).await;
    assert_eq!(r.as_ref().map_err(Error::code).unwrap_err(), "schema_invalid", "no key, no close: {r:?}");

    // the_board_carries_them
    lead.update("Task", large, json!({"backlog_rank": "1000"})).await;
    let site = k.hooks.site("projects").expect("projects' endpoints").clone();
    let req = ferrum_kernel::SiteRequest {
        tenant: lead.ctx.tenant,
        user: Some(lead.ctx.clone()),
        method: "GET".into(),
        path: "/tasks".into(),
        query: json!({"project": p.to_string()}).as_object().cloned().unwrap(),
        headers: Default::default(),
        body: vec![],
        client_ip: "203.0.113.9".into(),
    };
    let body: Value = serde_json::from_slice(&site.handle(k, req).await.expect("board").body).unwrap();
    let row = body["rows"].as_array().unwrap().iter().find(|r| r["id"] == json!(large.to_string())).cloned().expect("the task");
    for f in ["sprint", "story_points", "backlog_rank"] {
        assert!(row.as_object().unwrap().contains_key(f), "{f}: {row}");
    }
    assert_eq!(dec(&row["story_points"]), n("8"));
}

/// PRJ-03: a task repeats every N days, weeks or months, on chosen weekdays, counted from its due date (upkeep) or from
/// its completion (the completing save); the next carries every field that is not one occurrence's own, its people
/// still here, and its sub-tasks with the links among them.
async fn repeating(w: &World) {
    let (admin, pm) = (&w.admin, &w.users["pm"]);
    let k = &pm.k;
    let tenant = admin.ctx.tenant;
    // A field the workspace added to tasks.
    let area: ferrum_kernel::customize::NewCustomization =
        serde_json::from_value(json!({"entity": "Task", "op": {"op": "add_field", "field": {"name": "x_area", "type": "data", "label": "Area"}}})).unwrap();
    k.batch_customizations(&admin.ctx, vec![area], false).await.map_err(|(_, e)| e).expect("an added field");
    let pm = &reload(pm).await;
    let today = Utc::now().date_naive();
    let day = |n: i64| (today + Duration::days(n)).to_string();
    let p = uid(&pm.insert("Project", json!({"project_name": "Repeats", "company": w.cid})).await);
    let next_of = |t: Uuid| async move { pm.list("Task", json!({"repeated_from": t.to_string()})).await };
    let upkeep = || ferrum_app_projects::maintenance(k, tenant);

    // after_completion
    let weekly = uid(&pm
        .insert("Task", json!({"subject": "Weekly check", "project": p.to_string(), "repeat": "Weekly", "repeat_from": "Completion", "exp_end_date": day(-7)}))
        .await);
    pm.update("Task", weekly, json!({"status": "Completed"})).await;
    let made = next_of(weekly).await;
    assert_eq!(made.len(), 1, "made by the completing save");
    assert_eq!(made[0]["exp_end_date"], json!(day(7)), "a week from the day it was completed");
    upkeep().await.expect("upkeep");
    assert_eq!(next_of(weekly).await.len(), 1, "upkeep makes no other");
    // reopened_and_completed_again_makes_no_second
    pm.update("Task", weekly, json!({"status": "Open"})).await;
    pm.update("Task", weekly, json!({"status": "Completed"})).await;
    assert_eq!(next_of(weekly).await.len(), 1);
    // upkeep_leaves_completion_tasks_alone
    let waiting = uid(&pm
        .insert("Task", json!({"subject": "When done", "project": p.to_string(), "repeat": "Daily", "repeat_from": "Completion", "exp_end_date": day(-3)}))
        .await);
    upkeep().await.expect("upkeep");
    assert!(next_of(waiting).await.is_empty(), "made only on completion");

    // the_copy_carries_sub_tasks_and_their_links, added_fields_are_copied, one_occurrence_only_fields_are_not
    let fixed = uid(&pm
        .insert(
            "Project",
            json!({"project_name": "Retainer", "company": w.cid, "customer": w.globex, "proj_billing_method": "Fixed Price", "proj_contract_value": "1000"}),
        )
        .await);
    let sprint = pm.insert("Sprint", json!({"sprint_name": "Now", "project": fixed.to_string(), "start_date": day(0), "end_date": day(13)})).await;
    let outside = uid(&pm.insert("Task", json!({"subject": "Outside", "project": fixed.to_string()})).await);
    let parent = uid(&pm
        .insert(
            "Task",
            json!({"subject": "Monthly report", "project": fixed.to_string(), "repeat": "Weekly", "exp_start_date": day(-2), "exp_end_date": day(0),
                   "x_area": "North", "story_points": "3", "progress": "40", "is_milestone": true, "billing_percent": "10", "sprint": sprint["id"],
                   "assigned_to": [{"user": "lead@acme.test"}]}),
        )
        .await);
    let sub = |subject: &str| json!({"subject": subject, "project": fixed.to_string(), "parent_task": parent.to_string(), "exp_start_date": day(-1), "exp_end_date": day(0)});
    let a = uid(&pm.insert("Task", sub("Gather")).await);
    let mut b = sub("Write");
    b["depends_on"] = json!([{"task": a.to_string()}, {"task": outside.to_string()}]);
    let b = uid(&pm.insert("Task", b).await);
    let c = uid(&pm.insert("Task", sub("Dropped")).await);
    pm.update("Task", c, json!({"status": "Cancelled"})).await;
    // a_person_who_left_is_left_off: an address that is no user any more, written as the engine would have kept it.
    let sys = Ctx::system(tenant, k.registry.schema(tenant).await.unwrap());
    let mut tx = k.db.tenant_tx(tenant).await.unwrap();
    k.set_child_rows_tx(&sys, &mut tx, "Task", "assigned_to", parent, vec![obj(json!({"user": "lead@acme.test"})), obj(json!({"user": "gone@acme.test"}))])
        .await
        .expect("people");
    tx.commit().await.unwrap();
    upkeep().await.expect("upkeep");
    let made = next_of(parent).await;
    assert_eq!(made.len(), 1, "the next occurrence");
    let next = pm.get("Task", uid(&made[0])).await;
    assert_eq!((next["exp_start_date"].clone(), next["exp_end_date"].clone()), (json!(day(5)), json!(day(7))));
    assert_eq!(next["x_area"], json!("North"), "a field the workspace added is copied");
    assert_eq!(dec(&next["story_points"]), n("3"));
    assert!(next["billing_percent"].is_null() && next["sprint"].is_null(), "no billing share, no sprint: {next:?}");
    assert_eq!((next["status"].clone(), dec(&next["progress"])), (json!("Open"), n("0")));
    let people: Vec<Value> = next["assigned_to"].as_array().unwrap().iter().map(|r| r["user"].clone()).collect();
    assert_eq!(people, [json!("lead@acme.test")], "who left is left off");
    let kids = pm.list("Task", json!({"parent_task": uid(&next).to_string()})).await;
    let mut names: Vec<String> = kids.iter().map(|t| t["subject"].as_str().unwrap().to_string()).collect();
    names.sort();
    assert_eq!(names, ["Gather", "Write"], "its sub-tasks, not the cancelled one");
    let (a2, b2) = (kids.iter().find(|t| t["subject"] == json!("Gather")).unwrap(), kids.iter().find(|t| t["subject"] == json!("Write")).unwrap());
    assert_eq!(a2["exp_end_date"], json!(day(7)), "moved by the same days");
    let b2 = pm.get("Task", uid(b2)).await;
    let waits: Vec<Value> = b2["depends_on"].as_array().unwrap().iter().map(|r| r["task"].clone()).collect();
    assert_eq!(waits, [a2["id"].clone()], "it waits for the copy of its link, not for the task outside");
    let _ = b;

    // rules
    let mut twice = json!({"subject": "Twice", "project": p.to_string(), "repeat": "Weekly", "exp_end_date": day(3)});
    twice["repeat_weekdays"] = json!([{"weekday": "Monday"}, {"weekday": "Monday"}]);
    let r = pm.try_insert("Task", twice).await;
    assert!(field_error(&r, "weekday", "twice"), "{r:?}");
    let r = pm.try_insert("Task", json!({"subject": "Undated", "project": p.to_string(), "repeat": "Daily"})).await;
    assert!(field_error(&r, "exp_end_date", ""), "{r:?}");
}

/// PRJ-02: fields a workspace adds to tasks reach the board: plain ones marked to show in lists or as filters, at most
/// twelve, each only to whoever may read it.
async fn added_fields_reach_the_board(w: &World) {
    let admin = &w.admin;
    let k = &admin.k;
    let add = |field: Value| {
        serde_json::from_value::<ferrum_kernel::customize::NewCustomization>(json!({"entity": "Task", "op": {"op": "add_field", "field": field}})).unwrap()
    };
    let mut fields = vec![
        add(json!({"name": "x_zone", "type": "select", "label": "Zone", "options": ["North", "South"], "in_list": true, "in_filter": true})),
        add(json!({"name": "x_secret", "type": "data", "label": "Secret", "in_list": true})),
        add(json!({"name": "x_customer", "type": "link", "to": "Customer", "label": "Customer", "in_list": true})),
        add(json!({"name": "x_notes", "type": "text", "label": "Notes", "in_list": true})),
    ];
    // With the packaged client_visible, x_zone and x_secret, these make fourteen: the last two are past the twelve.
    for i in 1..=11 {
        fields.push(add(json!({"name": format!("x_f{i}"), "type": "data", "label": format!("F{i}"), "in_list": true})));
    }
    k.batch_customizations(&admin.ctx, fields, false).await.map_err(|(_, e)| e).expect("added fields");
    let admin = &reload(admin).await;
    let rule = |v: Value| serde_json::from_value::<ferrum_meta::PermissionDef>(v).unwrap();
    for r in [json!({"entity": "Task", "read": true, "hide": ["x_secret"]}), json!({"entity": "Project", "read": true})] {
        k.set_role_permission(&admin.ctx, "Board Reader", &rule(r)).await.expect("rule");
    }
    let reader = k.create_user(&admin.ctx, "boards@acme.test", "boards", Some("Correct-Horse-9"), &["Board Reader".into()], false).await.expect("user");
    let reader = U { k: k.clone(), ctx: k.load_ctx(admin.ctx.tenant, reader, None, "it".into()).await.expect("ctx") };
    let pm = &reload(&w.users["pm"]).await;
    let p = uid(&pm.insert("Project", json!({"project_name": "Fields", "company": w.cid})).await);
    pm.insert(
        "Task",
        json!({"subject": "Survey", "project": p.to_string(), "x_zone": "North", "x_secret": "sealed", "x_f9": "nine", "x_f10": "ten", "x_notes": "long"}),
    )
    .await;
    let board = |who: &U| {
        let req = ferrum_kernel::SiteRequest {
            tenant: who.ctx.tenant,
            user: Some(who.ctx.clone()),
            method: "GET".into(),
            path: "/tasks".into(),
            query: json!({"project": p.to_string()}).as_object().cloned().unwrap(),
            headers: Default::default(),
            body: vec![],
            client_ip: "203.0.113.9".into(),
        };
        let (k, site) = (who.k.clone(), who.k.hooks.site("projects").expect("projects' endpoints").clone());
        async move {
            let body: Value = serde_json::from_slice(&site.handle(&k, req).await.expect("board").body).unwrap();
            body["rows"][0].as_object().cloned().expect("the task")
        }
    };
    let row = board(pm).await;
    assert_eq!((row["x_zone"].clone(), row["x_secret"].clone(), row["x_f9"].clone()), (json!("North"), json!("sealed"), json!("nine")), "{row:?}");
    for f in ["x_customer", "x_notes", "x_f10", "x_f11"] {
        assert!(!row.contains_key(f), "{f} is not on the board: {row:?}");
    }
    let row = board(&reader).await;
    assert!(row.contains_key("x_zone") && !row.contains_key("x_secret"), "a field the reader may not read is left out: {row:?}");
}

/// Runs the automations of every event waiting.
async fn drain(k: &Kernel) {
    while k.dispatch_outbox_once().await.unwrap_or(0) > 0 {}
}

/// PRJ-09 (the app's part): Projects ships three automations, switched on: an overdue task and a completed milestone
/// tell the project's manager, a task due tomorrow tells its people; all in the app.
async fn shipped_automations(w: &World) {
    let (admin, pm) = (&w.admin, &reload(&w.users["pm"]).await);
    let k = &pm.k;
    let tenant = admin.ctx.tenant;
    let today = Utc::now().date_naive();
    let day = |n: i64| (today + Duration::days(n)).to_string();
    let told = |template: &'static str| async move {
        let mut tx = k.db.system_tx().await.unwrap();
        // An in-app message names its person by user; mail by address.
        let who: Vec<String> = sqlx::query_scalar(
            "select coalesce(m.recipient, u.email::text) as who from message_send m left join app_user u on u.tenant_id = m.tenant_id and u.id = m.user_id \
             where m.tenant_id = $1 and m.template = $2 order by who",
        )
        .bind(tenant)
        .bind(template)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        who
    };
    let sql = |q: &'static str| async move {
        let mut tx = k.db.system_tx().await.unwrap();
        sqlx::query(q).bind(tenant).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    };
    // What the earlier sections left in the outbox runs first, so each check below counts its own.
    drain(k).await;

    // the_three_are_installed_on
    let mut tx = k.db.system_tx().await.unwrap();
    let rows: Vec<(String, bool)> =
        sqlx::query_as("select package_key, is_active from automation where tenant_id = $1 and package = 'projects' order by package_key")
            .bind(tenant)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    let schedule: Option<Value> =
        sqlx::query_scalar("select schedule from automation where tenant_id = $1 and package = 'projects' and package_key = 'projects_task_due_tomorrow'")
            .bind(tenant)
            .fetch_optional(&mut *tx)
            .await
            .unwrap()
            .flatten();
    tx.commit().await.unwrap();
    let keys: Vec<(&str, bool)> = rows.iter().map(|(k, a)| (k.as_str(), *a)).collect();
    // S14-5-chat (final packet) ships a fourth: a task's status change to the project's Slack channel.
    assert_eq!(
        keys,
        [("projects_milestone_reached", true), ("projects_status_to_chat", true), ("projects_task_due_tomorrow", true), ("projects_task_overdue", true)]
    );
    // due_tomorrow_is_scheduled
    assert_eq!(schedule.unwrap_or_default()["relative"]["field"], json!("exp_end_date"));

    // an_overdue_task_tells_the_manager
    let managed = uid(&pm.insert("Project", json!({"project_name": "Managed", "company": w.cid, "proj_project_manager": "vic@acme.test"})).await);
    let late = uid(&pm.insert("Task", json!({"subject": "Late", "project": managed.to_string(), "exp_end_date": day(3)})).await);
    let mut tx = k.db.tenant_tx(tenant).await.unwrap();
    sqlx::query("update e_task set exp_end_date = $3 where tenant_id = $1 and id = $2")
        .bind(tenant)
        .bind(late)
        .bind(today - Duration::days(1))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    ferrum_app_projects::maintenance(k, tenant).await.expect("upkeep");
    drain(k).await;
    assert_eq!(told("projects.task_overdue").await, ["vic@acme.test"], "the project's manager, once");
    ferrum_app_projects::maintenance(k, tenant).await.expect("upkeep again");
    drain(k).await;
    assert_eq!(told("projects.task_overdue").await.len(), 1, "a second upkeep moves nothing");

    // a_person_moving_a_late_task_back_tells_too
    let working = uid(&pm.insert("Task", json!({"subject": "Stuck", "project": managed.to_string(), "exp_end_date": day(-2), "status": "Working"})).await);
    drain(k).await;
    let back = pm.update("Task", working, json!({"status": "Open"})).await;
    assert_eq!(back["status"], json!("Overdue"));
    drain(k).await;
    assert_eq!(told("projects.task_overdue").await.len(), 2);

    // no_manager_no_message
    let loose = uid(&pm.insert("Project", json!({"project_name": "Unmanaged", "company": w.cid})).await);
    let quiet = uid(&pm.insert("Task", json!({"subject": "Quiet", "project": loose.to_string(), "exp_end_date": day(3)})).await);
    let mut tx = k.db.tenant_tx(tenant).await.unwrap();
    sqlx::query("update e_task set exp_end_date = $3 where tenant_id = $1 and id = $2")
        .bind(tenant)
        .bind(quiet)
        .bind(today - Duration::days(1))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    ferrum_app_projects::maintenance(k, tenant).await.expect("upkeep");
    drain(k).await;
    assert_eq!(told("projects.task_overdue").await.len(), 2, "nobody to tell");
    let mut tx = k.db.system_tx().await.unwrap();
    let failed: i64 = sqlx::query_scalar(
        "select count(*) from automation_run r join automation a on a.id = r.automation_id where a.tenant_id = $1 and a.package = 'projects' and r.status = 'failed'",
    )
    .bind(tenant)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(failed, 0, "and no run failed");

    // a_completed_milestone_tells_the_manager
    let milestone = uid(&pm.insert("Task", json!({"subject": "Go-live", "project": managed.to_string(), "is_milestone": true})).await);
    let plain = uid(&pm.insert("Task", json!({"subject": "Plain", "project": managed.to_string()})).await);
    pm.update("Task", milestone, json!({"status": "Completed"})).await;
    pm.update("Task", plain, json!({"status": "Completed"})).await;
    drain(k).await;
    assert_eq!(told("projects.milestone_reached").await, ["vic@acme.test"]);
    pm.update("Task", milestone, json!({"description": "Live on Monday"})).await;
    drain(k).await;
    assert_eq!(told("projects.milestone_reached").await.len(), 1, "an edit after does not tell again");

    // an_administrator_switches_one_off
    sql("update automation set is_active = false where tenant_id = $1 and package = 'projects' and package_key = 'projects_task_overdue'").await;
    let off = uid(&pm.insert("Task", json!({"subject": "Unheard", "project": managed.to_string(), "exp_end_date": day(-2), "status": "Working"})).await);
    pm.update("Task", off, json!({"status": "Open"})).await;
    drain(k).await;
    assert_eq!(told("projects.task_overdue").await.len(), 2, "switched off, it tells nobody");
}

/// An in-memory object store standing in for the workspace's file storage.
#[derive(Default)]
struct MemFiles(std::sync::Mutex<HashMap<String, Vec<u8>>>);

#[async_trait::async_trait]
impl ferrum_kernel::files::FileStore for MemFiles {
    async fn put(&self, key: &str, data: &[u8]) -> Result<()> {
        self.0.lock().unwrap().insert(key.to_string(), data.to_vec());
        Ok(())
    }
    async fn get(&self, key: &str) -> Result<Vec<u8>> {
        self.0.lock().unwrap().get(key).cloned().ok_or_else(|| Error::NotFound("object".into()))
    }
    async fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

/// PRJ-15, part 1: a file of tasks is checked through a mapping (records a workspace edits) and every problem is
/// written onto the import, row by row; nothing is made.
async fn import_check(w: &World) {
    let (pm, lead, mia, nora) =
        (&reload(&w.users["pm"]).await, &reload(&w.users["lead"]).await, &reload(&w.users["mia"]).await, &reload(&w.users["nora"]).await);
    let k = &pm.k;
    k.set_file_store(Arc::new(MemFiles::default()));

    // the_four_mappings_are_seeded
    let mut names: Vec<String> = pm.list("TaskImportMapping", json!({})).await.iter().map(|m| m["mapping_name"].as_str().unwrap().to_string()).collect();
    names.sort();
    assert_eq!(names, ["Asana (CSV export)", "Jira (CSV export)", "MS Project (CSV export)", "Spreadsheet"]);
    for m in pm.list("TaskImportMapping", json!({})).await {
        let m = pm.get("TaskImportMapping", uid(&m)).await;
        assert!(m["columns"].as_array().unwrap().iter().any(|c| c["target"] == json!("Subject")), "{m:?}");
    }
    let spreadsheet = uid(&pm.find_one("TaskImportMapping", json!({"mapping_name": "Spreadsheet"})).await);

    let project = uid(&pm
        .insert(
            "Project",
            json!({"project_name": "Importing", "company": w.cid, "proj_private": true,
                   "proj_members": [{"person": "lead@acme.test", "project_role": "Manager"}, {"person": "mia@acme.test", "project_role": "Member"}]}),
        )
        .await);
    let file = |who: &U, text: String| {
        let (k, ctx) = (who.k.clone(), who.ctx.clone());
        async move { k.store_file(&ctx, None, "plan.csv", "text/csv", text.as_bytes()).await.expect("stored")["url"].clone() }
    };
    let import = |who: &U, mapping: Uuid, url: Value| {
        let body = json!({"project": project.to_string(), "mapping": mapping.to_string(), "file": url});
        let (k, ctx) = (who.k.clone(), who.ctx.clone());
        async move { k.insert(&ctx, "TaskImport", obj(body)).await }
    };
    let tasks = || async { pm.list("Task", json!({"project": project.to_string()})).await.len() };
    let head = "Key,Task,Parent,Depends On,Status,Priority,Assignees,Start,End,Hours,Points,Milestone,Description";

    // check_finds_nothing_wrong_and_makes_nothing (and people_by_address_or_full_name)
    let mut ok = vec![head.to_string()];
    for i in 1..=10 {
        let parent = if i > 1 && i % 3 == 0 { format!("K{}", i - 1) } else { String::new() };
        let dep = if i > 1 { format!("K{}", i - 1) } else { String::new() };
        let who = if i % 2 == 0 { "lead@acme.test" } else { "mia" };
        ok.push(format!("K{i},Step {i},{parent},{dep},Open,High,{who},2027-01-0{},2027-01-1{},4,2,no,\"Notes, with a comma\"", i % 9 + 1, i % 9));
    }
    let url = file(lead, ok.join("\n")).await;
    let good = uid(&import(lead, spreadsheet, url).await.expect("a team manager makes an import"));
    let before = tasks().await;
    let r = lead.action("TaskImport", good, "check", json!({})).await;
    assert_eq!(r, json!({"state": "Checked", "rows": 10, "problems": 0}), "{:?}", pm.get("TaskImport", good).await["problems"]);
    assert_eq!(tasks().await, before, "Check makes nothing");

    // check_lists_every_problem
    let bad = [
        head.to_string(),
        "A,,,,,,,,,,,,".to_string(),
        "B,Second,Nowhere,,,,,,,,,,".to_string(),
        "C,Third,,,,,Zed Quarry,,,,,,".to_string(),
        "D,Fourth,,,,,,2027-13-01,,,,,".to_string(),
    ];
    let url = file(lead, bad.join("\n")).await;
    let wrong = uid(&import(lead, spreadsheet, url).await.unwrap());
    let r = lead.action("TaskImport", wrong, "check", json!({})).await;
    assert_eq!((r["state"].clone(), r["problems"].clone()), (json!("Draft"), json!(4)), "{r}");
    let text = pm.get("TaskImport", wrong).await["problems"].as_str().unwrap().to_string();
    assert_eq!(text.lines().count(), 4, "{text}");
    for row in ["row 2:", "row 3:", "row 4:", "row 5:"] {
        assert!(text.contains(row), "{row} in {text}");
    }
    assert!(!text.contains("Zed Quarry"), "a person is not named: {text}");

    // A lenient mapping: an unknown person is left out; a status mapped to Done needs a Done status.
    let lenient = uid(&pm
        .insert(
            "TaskImportMapping",
            json!({"mapping_name": "Lenient", "unknown_people": "Leave Out",
                   "columns": [{"target": "Subject", "source": "Task"}, {"target": "Assignees", "source": "Assignees"}, {"target": "Status", "source": "Status"}],
                   "values": [{"field": "Status", "source": "Finished", "becomes": "Done"}]}),
        )
        .await);
    let url = file(lead, "Task,Assignees,Status\nOne,Zed Quarry,\nTwo,lead@acme.test,Finished\n".to_string()).await;
    let leave = uid(&import(lead, lenient, url).await.unwrap());
    assert_eq!(lead.action("TaskImport", leave, "check", json!({})).await["problems"], json!(0), "an unknown person left out");
    // statuses_through_the_projects_workflow
    let mut statuses = vec![];
    for name in ["Open", "Working", "Cancelled"] {
        statuses.push(json!({"status": pm.find_one("TaskStatus", json!({"status_name": name})).await["id"]}));
    }
    let flow = pm.insert("TaskWorkflow", json!({"workflow_name": "Never done", "statuses": statuses})).await;
    pm.update("Project", project, json!({"proj_task_workflow": flow["id"]})).await;
    let r = lead.action("TaskImport", leave, "check", json!({})).await;
    assert_eq!(r["problems"], json!(1), "{r}");
    assert!(pm.get("TaskImport", leave).await["problems"].as_str().unwrap().contains("row 3: Status: Finished is Done"));

    // who_may
    for who in [mia, nora] {
        let url = file(who, "Task\nA\n".to_string()).await;
        assert!(denied(&import(who, spreadsheet, url).await), "a member or an outsider makes no import");
        assert!(denied(&who.try_action("TaskImport", good, "check", json!({})).await), "nor checks one");
    }
    assert!(nora.list("TaskImport", json!({"project": project.to_string()})).await.is_empty(), "an outsider reads no import of a private project");

    // the_gate
    let answer =
        k.invoke(&lead.ctx, invocation("projects.task_import.check", json!({"id": good.to_string()}), "imp:1")).await.expect("checked through the gate");
    assert_eq!(answer.result, json!({"state": "Checked", "rows": 10, "problems": 0}));
    let again = k.invoke(&lead.ctx, invocation("projects.task_import.check", json!({"id": good.to_string()}), "imp:1")).await.expect("answered");
    assert!(!answer.repeated && again.repeated);
    let r = k.invoke(&lead.ctx, ferrum_kernel::capability::Invocation::new("projects.task_import.check", json!({"id": good.to_string()}))).await;
    assert_eq!(r.as_ref().map_err(Error::code).unwrap_err(), "schema_invalid", "no key, no check: {r:?}");
}

/// PRJ-15, part 2: Import makes every row a task of the project, with its parent, its links and its people, as the
/// caller and in one transaction, or nothing; once; and every import goes, with its file, thirty days after it was made.
async fn import_run(w: &World) {
    let (admin, pm, lead, mia) = (&w.admin, &reload(&w.users["pm"]).await, &reload(&w.users["lead"]).await, &reload(&w.users["mia"]).await);
    let k = &pm.k;
    let tenant = admin.ctx.tenant;
    // A workspace rule a row of a file can break (the file passes Check; the task's save refuses it).
    let rule: ferrum_kernel::customize::NewCustomization = serde_json::from_value(
        json!({"entity": "Task", "op": {"op": "add_rule", "rule": {"name": "x_not_forbidden", "check": "doc.subject != 'Forbidden'", "message": "This title is not allowed"}}}),
    )
    .unwrap();
    k.batch_customizations(&admin.ctx, vec![rule], false).await.map_err(|(_, e)| e).expect("a rule");
    let (pm, lead) = (&reload(pm).await, &reload(lead).await);
    let spreadsheet = uid(&pm.find_one("TaskImportMapping", json!({"mapping_name": "Spreadsheet"})).await);
    let new_project = |name: &str| {
        let body = json!({"project_name": name, "company": w.cid,
                          "proj_members": [{"person": "lead@acme.test", "project_role": "Manager"}, {"person": "mia@acme.test", "project_role": "Member"}]});
        async move { uid(&pm.insert("Project", body).await) }
    };
    let file = |text: String| {
        let (k, ctx) = (lead.k.clone(), lead.ctx.clone());
        async move { k.store_file(&ctx, None, "plan.csv", "text/csv", text.as_bytes()).await.expect("stored")["url"].clone() }
    };
    let import = |project: Uuid, mapping: Uuid, url: Value| {
        let body = json!({"project": project.to_string(), "mapping": mapping.to_string(), "file": url});
        let (k, ctx) = (lead.k.clone(), lead.ctx.clone());
        async move { uid(&k.insert(&ctx, "TaskImport", obj(body)).await.expect("an import")) }
    };
    let count = |project: Uuid| async move { pm.list("Task", json!({"project": project.to_string()})).await.len() };
    let head = "Key,Task,Parent,Depends On,Status,Priority,Assignees,Start,End,Hours,Points,Milestone,Description";
    let tree = |forbidden: bool| {
        let mut rows = vec![head.to_string()];
        rows.push("P,Plan,,,Completed,High,lead@acme.test,2027-02-01,2027-02-05,8,3,no,The plan".into());
        rows.push("P1,Scope,P,,Completed,,mia,2027-02-01,2027-02-02,4,1,no,".into());
        rows.push("P2,Budget,P,P1,Open,,,2027-02-03,2027-02-05,4,2,no,".into());
        rows.push("B,Build,,P,Open,,lead@acme.test,2027-02-08,2027-02-26,40,8,no,".into());
        rows.push("B1,Backend,B,,Open,,,2027-02-08,2027-02-19,20,5,no,".into());
        rows.push(format!("B11,{},B1,,Open,,,2027-02-08,2027-02-12,8,2,no,", if forbidden { "Forbidden" } else { "Schema" }));
        rows.push("B12,API,B1,,Open,,,2027-02-15,2027-02-19,12,3,no,".into());
        rows.push("B2,Frontend,B,,Open,,,2027-02-15,2027-02-26,20,5,no,".into());
        rows.push("T,Test,,,Open,,,2027-03-01,2027-03-05,16,3,no,".into());
        rows.push("T1,Load test,T,T2,Completed,,,2027-03-01,2027-03-02,6,1,no,".into());
        rows.push("T2,Sign-off,T,,Open,,,2027-03-05,2027-03-05,,,yes,".into());
        rows.push("L,Launch,,T,Open,Urgent,,,2027-03-08,,,yes,".into());
        rows.join("\n")
    };

    // a_tree_is_imported, and history_is_not_refused: Load test is done and waits for Sign-off, which is open
    let p = new_project("Imported tree").await;
    let i = import(p, spreadsheet, file(tree(false)).await).await;
    let before = count(p).await;
    let done = lead.action("TaskImport", i, "run", json!({})).await;
    assert_eq!(done, json!({"state": "Imported", "tasks": 12}));
    assert_eq!(count(p).await, before + 12);
    let by = |subject: &'static str| async move { pm.find_one("Task", json!({"project": p.to_string(), "subject": subject})).await };
    let (plan, scope, budget, build, backend, launch) =
        (by("Plan").await, by("Scope").await, by("Budget").await, by("Build").await, by("Backend").await, by("Launch").await);
    assert_eq!((scope["parent_task"].clone(), backend["parent_task"].clone()), (plan["id"].clone(), build["id"].clone()));
    assert_eq!(by("API").await["parent_task"], backend["id"], "three levels");
    assert_eq!((plan["status"].clone(), budget["status"].clone()), (json!("Completed"), json!("Open")));
    let budget = pm.get("Task", uid(&budget)).await;
    assert_eq!(budget["depends_on"].as_array().unwrap().iter().map(|r| r["task"].clone()).collect::<Vec<_>>(), [scope["id"].clone()]);
    let plan = pm.get("Task", uid(&plan)).await;
    assert_eq!(plan["assigned_to"][0]["user"], json!("lead@acme.test"));
    assert_eq!(pm.get("Task", uid(&scope)).await["assigned_to"][0]["user"], json!("mia@acme.test"), "a person by full name");
    assert_eq!(
        (plan["exp_start_date"].clone(), plan["exp_end_date"].clone(), dec(&plan["expected_hours"]), dec(&plan["story_points"])),
        (json!("2027-02-01"), json!("2027-02-05"), n("8"), n("3"))
    );
    assert_eq!((launch["is_milestone"].clone(), launch["priority"].clone()), (json!(true), json!("Urgent")));
    let load = pm.get("Task", uid(&by("Load test").await)).await;
    assert_eq!(
        (load["status"].clone(), load["depends_on"][0]["task"].clone()),
        (json!("Completed"), by("Sign-off").await["id"].clone()),
        "an imported history"
    );
    let imp = pm.get("TaskImport", i).await;
    assert_eq!((imp["state"].clone(), imp["tasks_made"].clone()), (json!("Imported"), json!(12)));

    // once
    assert!(lead.try_action("TaskImport", i, "run", json!({})).await.is_err(), "an import runs once");
    let p2 = new_project("Keyed import").await;
    let keyed = import(p2, spreadsheet, file(tree(false)).await).await;
    for _ in 0..2 {
        k.invoke(&lead.ctx, invocation("projects.task_import.run", json!({"id": keyed.to_string()}), "i:1")).await.expect("run through the gate");
    }
    assert_eq!(count(p2).await, 12, "one key, one import");
    let r = k.invoke(&lead.ctx, ferrum_kernel::capability::Invocation::new("projects.task_import.run", json!({"id": keyed.to_string()}))).await;
    assert_eq!(r.as_ref().map_err(Error::code).unwrap_err(), "schema_invalid", "no key, no import: {r:?}");
    let p3 = new_project("Raced import").await;
    let raced = import(p3, spreadsheet, file(tree(false)).await).await;
    let (a, b) = tokio::join!(k.run_action(&lead.ctx, "TaskImport", raced, "run", json!({})), k.run_action(&lead.ctx, "TaskImport", raced, "run", json!({})));
    assert_eq!([a.is_ok(), b.is_ok()].iter().filter(|x| **x).count(), 1, "{a:?} {b:?}");
    assert_eq!(count(p3).await, 12);

    // all_or_none
    let p4 = new_project("Refused import").await;
    let bad = tree(false).replace("2027-02-08,2027-02-26", "2027-02-26,2027-02-08");
    let refused = import(p4, spreadsheet, file(bad).await).await;
    let r = lead.try_action("TaskImport", refused, "run", json!({})).await;
    assert!(matches!(&r, Err(Error::Validation(_))), "Check's problem refuses it: {r:?}");
    let forbidden = import(p4, spreadsheet, file(tree(true)).await).await;
    let r = lead.try_action("TaskImport", forbidden, "run", json!({})).await;
    assert!(matches!(&r, Err(Error::Invalid(m)) if m.contains("row 7 (Forbidden)")), "{r:?}");
    assert_eq!(count(p4).await, 0, "nothing made");
    let kept = pm.get("TaskImport", forbidden).await;
    assert!(kept["state"] != json!("Imported") && !kept["file"].is_null(), "unchanged, with its file: {kept:?}");

    // a_cycle_is_refused
    let cycle = format!("{head}\nA,Alpha,,B,Open,,,,,,,,\nB,Beta,,A,Open,,,,,,,,");
    let looped = import(p4, spreadsheet, file(cycle).await).await;
    let r = lead.try_action("TaskImport", looped, "run", json!({})).await;
    assert!(matches!(&r, Err(Error::Invalid(m)) if m.starts_with("row ")), "{r:?}");
    assert_eq!(count(p4).await, 0);

    // as_the_caller: a member runs nothing; a role that writes imports but adds no task is refused, nothing made
    assert!(denied(&mia.try_action("TaskImport", i, "run", json!({})).await));
    let rule = |v: Value| serde_json::from_value::<ferrum_meta::PermissionDef>(v).unwrap();
    for r in [
        json!({"entity": "TaskImport", "read": true, "write": true}),
        json!({"entity": "Project", "read": true}),
        json!({"entity": "TaskImportMapping", "read": true}),
    ] {
        k.set_role_permission(&admin.ctx, "Import Clerk", &rule(r)).await.expect("rule");
    }
    let clerk = k.create_user(&admin.ctx, "clerk@acme.test", "clerk", Some("Correct-Horse-9"), &["Import Clerk".into()], false).await.expect("user");
    let clerk = U { k: k.clone(), ctx: k.load_ctx(tenant, clerk, None, "it".into()).await.expect("ctx") };
    let p5 = new_project("Clerk's import").await;
    let theirs = import(p5, spreadsheet, file(tree(false)).await).await;
    let r = clerk.try_action("TaskImport", theirs, "run", json!({})).await;
    assert!(r.is_err(), "{r:?}");
    assert_eq!(count(p5).await, 0);

    // by_level
    let ms = uid(&pm.find_one("TaskImportMapping", json!({"mapping_name": "MS Project (CSV export)"})).await);
    let p6 = new_project("Outline").await;
    let outline = "ID,Name,Outline Level,Predecessors,Resource Names,Start,Finish\n1,Phase,1,,,,\n2,Step,2,,,,\n3,Next phase,1,1,,,\n";
    let levels = import(p6, ms, file(outline.to_string()).await).await;
    lead.action("TaskImport", levels, "run", json!({})).await;
    let phase = pm.find_one("Task", json!({"project": p6.to_string(), "subject": "Phase"})).await;
    assert_eq!(pm.find_one("Task", json!({"project": p6.to_string(), "subject": "Step"})).await["parent_task"], phase["id"]);

    // old_imports_go
    let fresh_draft = import(p4, spreadsheet, file(tree(false)).await).await;
    let old_draft = import(p4, spreadsheet, file(tree(false)).await).await;
    let file_of = |imp: Uuid| async move { pm.get("TaskImport", imp).await["file"].as_str().unwrap().rsplit('/').next().unwrap().parse::<Uuid>().unwrap() };
    let (old_file, done_file) = (file_of(old_draft).await, file_of(i).await);
    let mut tx = k.db.tenant_tx(tenant).await.unwrap();
    sqlx::query("update e_task_import set created_at = now() - interval '31 days' where tenant_id = $1 and id = any($2)")
        .bind(tenant)
        .bind(&[old_draft, i][..])
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    ferrum_app_projects::maintenance(k, tenant).await.expect("upkeep");
    for gone in [old_draft, i] {
        assert!(denied(&pm.try_get("TaskImport", gone).await), "an import thirty days old is gone");
    }
    for f in [old_file, done_file] {
        assert!(k.file_info(&pm.ctx, f).await.is_err(), "with its file");
    }
    pm.get("TaskImport", fresh_draft).await;
    pm.get("TaskImport", keyed).await;
    assert_eq!(count(p).await, before + 12, "the tasks it made stay");
    // A manager may delete one too.
    k.delete(&lead.ctx, "TaskImport", fresh_draft, None).await.expect("a manager deletes an import");

    // The cap: five hundred rows (the most Check lets through) are made in one request.
    let p8 = new_project("Five hundred").await;
    let mut many = vec![head.to_string()];
    for i in 1..=500 {
        many.push(format!("R{i},Row {i},{},,,,,,,1,,,", if i % 10 == 1 { String::new() } else { format!("R{}", (i - 1) / 10 * 10 + 1) }));
    }
    let big = import(p8, spreadsheet, file(many.join("\n")).await).await;
    let started = std::time::Instant::now();
    assert_eq!(lead.action("TaskImport", big, "run", json!({})).await["tasks"], json!(500));
    eprintln!("500-row import took {:?}", started.elapsed());

    // a_closed_project_takes_no_import
    let p7 = new_project("Closing").await;
    let late = import(p7, spreadsheet, file(format!("{head}\nA,Alpha,,,,,,,,,,,")).await).await;
    pm.action("Project", p7, "complete", json!({})).await;
    let r = lead.try_action("TaskImport", late, "run", json!({})).await;
    assert!(r.is_err(), "{r:?}");
    assert_eq!(count(p7).await, 0);
}

/// A connection made from the description the package offers, with a test secret, switched on.
async fn take_up(admin: &U, name: &str, secret: &str) -> Uuid {
    let package = ferrum_app_projects::packages().unwrap().into_iter().find(|p| p.name() == "projects").unwrap();
    let offer = package.manifest.connections.iter().find(|c| c["name"] == json!(name)).unwrap_or_else(|| panic!("{name} is offered")).clone();
    let input: ferrum_kernel::connections::ConnectionInput =
        serde_json::from_value(json!({"name": name, "label": name, "description": offer["description"], "secrets": {"hook_secret": secret}, "enabled": true}))
            .unwrap();
    admin.k.save_connection_def(&admin.ctx, None, &input).await.unwrap_or_else(|e| panic!("{name}: {e:?}"))
}

/// `sha256` HMAC of `body` under `secret`, in lowercase hex.
fn signed(secret: &str, body: &str) -> String {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

/// S14-5 (PROJ-GIT, the Git part): a Git host's pushes and pull requests arrive through a connection the package
/// offers, verified as its description says, each commit or pull request once, linked to the tasks its text names.
async fn code_changes(w: &World) {
    const SECRET: &str = "hook-secret-for-tests";
    let (admin, pm, lead) = (&w.admin, &reload(&w.users["pm"]).await, &reload(&w.users["lead"]).await);
    let k = &pm.k;
    let none = std::collections::BTreeMap::new();
    let hdr = |h: &[(&str, &str)]| h.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<std::collections::BTreeMap<_, _>>();
    let jobs = || async { while k.run_jobs_once(4).await.unwrap() > 0 {} };
    let project = uid(&pm.insert("Project", json!({"project_name": "Shop", "company": w.cid})).await);
    let task = |subject: &str| {
        let body = json!({"subject": subject, "project": project.to_string()});
        async move { pm.insert("Task", body).await }
    };
    let (login, cart) = (task("Login").await, task("Cart").await);
    let (login_no, cart_no) = (login["number"].as_str().unwrap().to_string(), cart["number"].as_str().unwrap().to_string());
    let changes = |filters: Value| pm.list("CodeChange", filters);
    // A list carries no table rows: a change's tasks are read on the record itself.
    let linked = |c: &Doc| {
        let id = uid(c);
        async move { pm.get("CodeChange", id).await["tasks"].as_array().unwrap().iter().map(|r| r["task"].as_str().unwrap().to_string()).collect::<Vec<_>>() }
    };

    // github_sample_maps, push_links_named_tasks (a push as GitHub sends it: docs.github.com webhook-events, push)
    let gh = take_up(admin, "git_github_commits", SECRET).await;
    let push = |delivery: &str, commits: Value| {
        let body = json!({"ref": "refs/heads/main", "repository": {"full_name": "acme/shop"}, "pusher": {"name": "dev"}, "commits": commits}).to_string();
        let (k, sig, delivery) = (k.clone(), format!("sha256={}", signed(SECRET, &body)), delivery.to_string());
        async move {
            k.connection_inbound(
                gh,
                &hdr(&[("x-hub-signature-256", &sig), ("x-github-delivery", &delivery)]),
                &std::collections::BTreeMap::new(),
                body.as_bytes(),
            )
            .await
        }
    };
    let commit = |id: &str, message: &str| {
        json!({"id": id, "message": message, "timestamp": "2026-12-01T10:15:00+05:30", "url": format!("https://github.com/acme/shop/commit/{id}"),
               "author": {"name": "Dev One", "email": "dev@acme.test", "username": "dev1"}})
    };
    let first = format!("{login_no}: sign in with a passkey\n\nAlso touches {cart_no} and TASK-99999");
    push("d-1", json!([commit("abc123", &first), commit("def456", "chore: tidy")])).await.expect("accepted");
    jobs().await;
    let log = admin.k.connection_inbound_log(&admin.ctx, gh, 5).await.unwrap();
    let c = changes(json!({"change_key": "github:acme/shop:commit:abc123"})).await;
    assert_eq!(c.len(), 1, "{log:?}");
    let c = &c[0];
    assert_eq!(
        (c["provider"].clone(), c["repository"].clone(), c["kind"].clone(), c["ref"].clone(), c["title"].clone(), c["url"].clone()),
        (
            json!("GitHub"),
            json!("acme/shop"),
            json!("Commit"),
            json!("abc123"),
            json!(format!("{login_no}: sign in with a passkey")),
            json!("https://github.com/acme/shop/commit/abc123")
        )
    );
    assert_eq!((c["author_name"].clone(), c["author_email"].clone()), (json!("Dev One"), json!("dev@acme.test")));
    assert!(c["happened_at"].as_str().is_some_and(|t| t.starts_with("2026-12-01")), "{c:?}");
    assert_eq!(linked(c).await, [login["id"].as_str().unwrap(), cart["id"].as_str().unwrap()], "the tasks it names, an unknown number ignored");
    assert!(linked(&changes(json!({"ref": "def456"})).await[0]).await.is_empty(), "a commit naming no task links none");

    // same_commit_twice_one_row: the commit pushed again (another branch), and the same delivery again
    push("d-2", json!([commit("abc123", &first), commit("fed789", &format!("{cart_no} wip"))])).await.expect("another delivery");
    assert!(push("d-2", json!([commit("zzz000", "x")])).await.is_err(), "a delivery id is taken once");
    jobs().await;
    assert_eq!(changes(json!({"repository": "acme/shop", "kind": "Commit"})).await.len(), 3, "abc123, def456, fed789: each once");
    // two deliveries of one commit taken at once still make one row (the unique change key decides)
    push("d-3", json!([commit("race01", "race")])).await.expect("accepted");
    // (another body: a signature without a timestamp takes one body once, whatever its delivery id)
    push("d-4", json!([commit("race01", "race, amended")])).await.expect("accepted");
    let (a, b) = tokio::join!(k.run_jobs_once(1), k.run_jobs_once(1));
    a.unwrap();
    b.unwrap();
    jobs().await;
    assert_eq!(changes(json!({"ref": "race01"})).await.len(), 1, "{:?}", admin.k.connection_inbound_log(&admin.ctx, gh, 5).await);

    // a_wrong_signature_is_refused
    let body = json!({"repository": {"full_name": "acme/shop"}, "commits": [commit("bad000", "forged")]}).to_string();
    let r = k.connection_inbound(gh, &hdr(&[("x-hub-signature-256", "sha256=00"), ("x-github-delivery", "d-9")]), &none, body.as_bytes()).await;
    assert!(r.is_err(), "{r:?}");
    jobs().await;
    assert!(changes(json!({"ref": "bad000"})).await.is_empty());

    // edited_pr_relinks: opened naming one task, edited to name the other, then merged: one row throughout
    let prs = take_up(admin, "git_github_pull_requests", SECRET).await;
    let pr = |delivery: &str, body_text: Value, state: &str, merged: bool| {
        let body = json!({"action": "edited", "number": 7, "repository": {"full_name": "acme/shop"},
                          "pull_request": {"number": 7, "title": "Passkeys", "body": body_text, "state": state, "merged": merged,
                                           "updated_at": "2026-12-01T11:00:00Z", "html_url": "https://github.com/acme/shop/pull/7",
                                           "head": {"ref": "feature/passkeys"}, "user": {"login": "dev1"}}})
        .to_string();
        let (k, sig, delivery) = (k.clone(), format!("sha256={}", signed(SECRET, &body)), delivery.to_string());
        async move {
            k.connection_inbound(
                prs,
                &hdr(&[("x-hub-signature-256", &sig), ("x-github-delivery", &delivery)]),
                &std::collections::BTreeMap::new(),
                body.as_bytes(),
            )
            .await
        }
    };
    pr("p-1", json!(format!("Closes {login_no}")), "open", false).await.expect("accepted");
    jobs().await;
    let one = |log: Vec<Value>| async move {
        let rows = changes(json!({"change_key": "github:acme/shop:pr:7"})).await;
        assert_eq!(rows.len(), 1, "{log:?}");
        rows[0].clone()
    };
    let p = one(admin.k.connection_inbound_log(&admin.ctx, prs, 5).await.unwrap()).await;
    assert_eq!((p["kind"].clone(), p["state"].clone(), p["author_name"].clone()), (json!("Pull Request"), json!("open"), json!("dev1")));
    assert_eq!(linked(&p).await, [login["id"].as_str().unwrap()]);
    pr("p-2", json!(format!("Closes {cart_no}")), "open", false).await.expect("accepted");
    jobs().await;
    assert_eq!(linked(&one(vec![]).await).await, [cart["id"].as_str().unwrap()], "an edited description re-links");
    pr("p-3", Value::Null, "closed", true).await.expect("accepted");
    jobs().await;
    let p = one(vec![]).await;
    assert_eq!(p["state"], json!("merged"));
    assert!(linked(&p).await.is_empty(), "no number left in the title, branch or an empty description");

    // GitLab (a token, not a signature) and Forgejo (Ferrum's own forge: a hex signature without a prefix)
    let gl = take_up(admin, "git_gitlab_merge_requests", SECRET).await;
    let body = json!({"object_kind": "merge_request", "user": {"username": "dev2"}, "project": {"path_with_namespace": "acme/api"},
                      "object_attributes": {"iid": 3, "title": format!("{cart_no} totals"), "description": null, "source_branch": "totals",
                                            "state": "opened", "url": "https://gitlab.com/acme/api/-/merge_requests/3", "updated_at": "2026-12-01T12:00:00Z"}})
    .to_string();
    let r = k.connection_inbound(gl, &hdr(&[("x-gitlab-token", "wrong"), ("x-gitlab-event-uuid", "g-0")]), &none, body.as_bytes()).await;
    assert!(r.is_err(), "a wrong token is refused: {r:?}");
    k.connection_inbound(gl, &hdr(&[("x-gitlab-token", SECRET), ("x-gitlab-event-uuid", "g-1")]), &none, body.as_bytes()).await.expect("accepted");
    let fj = take_up(admin, "git_forgejo_commits", SECRET).await;
    let body = json!({"repository": {"full_name": "acme/infra"}, "commits": [commit("f00d01", &format!("{login_no} deploy"))]}).to_string();
    let sig = signed(SECRET, &body);
    k.connection_inbound(fj, &hdr(&[("x-gitea-signature", &sig), ("x-gitea-delivery", "f-1")]), &none, body.as_bytes()).await.expect("accepted");
    jobs().await;
    let g = changes(json!({"change_key": "gitlab:acme/api:pr:3"})).await;
    assert_eq!(g.len(), 1, "{:?}", admin.k.connection_inbound_log(&admin.ctx, gl, 5).await);
    assert_eq!(
        (g[0]["provider"].clone(), g[0]["state"].clone(), linked(&g[0]).await),
        (json!("GitLab"), json!("opened"), vec![cart["id"].as_str().unwrap().to_string()])
    );
    let f = changes(json!({"change_key": "forgejo:acme/infra:commit:f00d01"})).await;
    assert_eq!(f.len(), 1, "{:?}", admin.k.connection_inbound_log(&admin.ctx, fj, 5).await);
    assert_eq!(linked(&f[0]).await, [login["id"].as_str().unwrap()]);

    // only_the_connection_writes: people read code changes and make none by hand
    assert!(!lead.list("CodeChange", json!({"repository": "acme/shop"})).await.is_empty(), "a Projects User reads them");
    for who in [pm, lead] {
        let r = who.try_insert("CodeChange", json!({"change_key": "x:y:commit:1", "title": "By hand"})).await;
        assert!(denied(&r), "{r:?}");
    }

    // erasure_blanks_author
    admin.k.erase_personal_data(&admin.ctx, "dev@acme.test", "asked").await.expect("erased");
    let c = &changes(json!({"change_key": "github:acme/shop:commit:abc123"})).await[0];
    assert_eq!((c["author_name"].clone(), c["author_email"].clone()), (Value::Null, Value::Null), "{c:?}");
    assert_eq!(c["title"], json!(format!("{login_no}: sign in with a passkey")), "the change itself stays");
}

/// S8-A-PRJ: the portfolio dashboard Projects ships arrives with Studio, and every figure on it is read with the
/// viewer's own rights (`projects_items_install_and_show_with_a_projects_user_rights`).
async fn portfolio_dashboard(w: &World) {
    use ferrum_studio::builder;
    let (admin, pm, lead, mia) = (&w.admin, &reload(&w.users["pm"]).await, &reload(&w.users["lead"]).await, &reload(&w.users["mia"]).await);
    let k = &pm.k;
    let boards = builder::list(k, &admin.ctx, "Dashboard", None, None, Some("projects")).await.expect("the package's dashboards");
    let board = boards
        .as_array()
        .or_else(|| boards["rows"].as_array())
        .unwrap()
        .iter()
        .find(|d| d["label"] == json!("Projects portfolio"))
        .cloned()
        .unwrap_or_else(|| panic!("Projects portfolio is installed: {boards}"));
    assert_eq!((board["is_standard"].clone(), board["package"].clone()), (json!(true), json!("projects")), "{board}");
    let board: Uuid = board["id"].as_str().unwrap().parse().unwrap();
    let read = |u: &U| {
        let (k, ctx) = (u.k.clone(), u.ctx.clone());
        async move {
            let data = builder::dashboard_read(&k, &ctx, board, &serde_json::Map::new(), true)
                .await
                .unwrap_or_else(|e| panic!("the dashboard for {}: {e:?}", ctx.email));
            data["items"].as_array().unwrap().iter().map(|i| (i["i"].as_str().unwrap().to_string(), i["widget"].clone())).collect::<HashMap<String, Value>>()
        }
    };
    let value = |items: &HashMap<String, Value>, i: &str| dec(&items.get(i).unwrap_or_else(|| panic!("no {i}: {items:?}"))["value"]);

    // What everyone counts before, so the figures below are the records made here.
    let (before_pm, before_mia) = (read(pm).await, read(mia).await);
    let today = Utc::now().date_naive();
    let month_end = (today.with_day(1).unwrap() + chrono::Months::new(1)).pred_opt().unwrap();
    let open = uid(&pm.insert("Project", json!({"project_name": "Dash Open", "company": w.cid, "end_date": month_end.to_string(), "budget": "1000"})).await);
    let secret = uid(&pm
        .insert(
            "Project",
            json!({"project_name": "Dash Secret", "company": w.cid, "proj_private": true, "end_date": month_end.to_string(),
                                   "proj_members": [{"person": "lead@acme.test", "project_role": "Member"}]}),
        )
        .await);
    for p in [open, secret] {
        pm.insert("ProjectRisk", json!({"title": "Slip", "project": p.to_string(), "probability": "High", "impact": "High"})).await;
        pm.insert("ProjectIssue", json!({"title": "Bug", "project": p.to_string()})).await;
    }

    // A widget is kept for the dashboard's interval and read again on `fresh` only once it is ten seconds old
    // (Studio's cache): wait that long, as Studio's own suite does.
    tokio::time::sleep(std::time::Duration::from_millis(10_200)).await;
    // A Projects Manager counts both projects, both risks and both issues, and sees costs.
    let seen = read(pm).await;
    for (i, add) in [("open", 2), ("ending", 2), ("risks", 2), ("issues", 2)] {
        assert_eq!(value(&seen, i) - value(&before_pm, i), Decimal::from(add), "{i}: {seen:?}");
    }
    assert!(seen.contains_key("status") && seen.contains_key("matrix") && seen.contains_key("late") && !seen.contains_key("money"), "{seen:?}");
    // Costs are on the managers' own dashboard.
    let costs = boards
        .as_array()
        .or_else(|| boards["rows"].as_array())
        .unwrap()
        .iter()
        .find(|d| d["label"] == json!("Projects budget and cost"))
        .cloned()
        .unwrap_or_else(|| panic!("Projects budget and cost is installed: {boards}"));
    let costs: Uuid = costs["id"].as_str().unwrap().parse().unwrap();
    let money = builder::dashboard_read(k, &pm.ctx, costs, &serde_json::Map::new(), true).await.expect("a manager reads the costs");
    assert!(money["items"].as_array().unwrap().iter().any(|i| i["i"] == json!("money")), "{money}");
    let r = builder::dashboard_read(k, &mia.ctx, costs, &serde_json::Map::new(), false).await;
    assert_eq!(r.as_ref().map_err(Error::code).unwrap_err(), "not_found", "a Projects User is not shown the costs: {r:?}");
    // A Projects User outside the private project counts only the open one, and is shown no costs.
    let seen = read(mia).await;
    for (i, add) in [("open", 1), ("ending", 1), ("risks", 1), ("issues", 1)] {
        assert_eq!(value(&seen, i) - value(&before_mia, i), Decimal::from(add), "{i}: the private project is not counted: {seen:?}");
    }
    assert!(!seen.contains_key("money"), "costs are shared with Projects Managers only: {seen:?}");
    // Its team member counts it.
    let seen = read(lead).await;
    assert!(value(&seen, "open") >= Decimal::from(2), "{seen:?}");
    // Someone with no Projects role is not shown the dashboard at all.
    let id =
        admin.k.create_user(&admin.ctx, "outsider@acme.test", "outsider", Some("Correct-Horse-9"), &["Accounts Manager".into()], false).await.expect("user");
    let outsider = admin.k.load_ctx(admin.ctx.tenant, id, None, "it".into()).await.unwrap();
    let r = builder::dashboard_read(k, &outsider, board, &serde_json::Map::new(), false).await;
    assert_eq!(r.as_ref().map_err(Error::code).unwrap_err(), "not_found", "{r:?}");
}

/// S14-5-chat: a task's status change is queued for its project's Slack channel through Comms' `chat_slack`
/// connection; a save is never refused for it, and nothing is sent in the suite (the job is not run).
async fn a_status_change_is_queued_for_the_projects_channel(w: &World) {
    let pm = &reload(&w.users["pm"]).await;
    let k = &pm.k;
    let tenant = pm.ctx.tenant;
    // The queued calls of this workspace to Comms' Slack post, as (channel, text), oldest first.
    // Automations run from the outbox: deliver what the saves left there, then read the queued calls.
    let queued = || async move {
        drain(k).await;
        let mut tx = k.db.tenant_tx(tenant).await.unwrap();
        let rows = sqlx::query_as::<_, (Option<String>, Option<String>)>(
            "select payload->'call'->'inputs'->>'channel', payload->'call'->'inputs'->>'text' from job \
             where tenant_id = $1 and kind = 'platform.connection.call' and payload->'call'->>'connection' = 'chat_slack' \
             and payload->'call'->>'operation' = 'post' order by created_at, id",
        )
        .bind(tenant)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        rows
    };
    let website = uid(&pm.insert("Project", json!({"project_name": "Website", "company": w.cid, "proj_chat_channel": "C0123"})).await);
    let task = pm.insert("Task", json!({"subject": "Fix login", "project": website.to_string()})).await;
    let (fix, number) = (uid(&task), task["number"].as_str().unwrap().to_string());
    assert!(queued().await.is_empty(), "a new task is no status change");
    // 1. Its status moves from the To Do status to the In Progress one, with no Slack connection in the workspace.
    let r = pm.try_update("Task", fix, json!({"status": "Working"})).await;
    assert!(r.is_ok(), "a save is never refused for chat: {r:?}");
    let jobs = queued().await;
    assert_eq!(jobs, [(Some("C0123".to_string()), Some(format!("{number} Fix login: Working (Website)")))], "one call, queued");
    // 2. The subject changes, the status does not: nothing more.
    pm.update("Task", fix, json!({"subject": "Fix login page"})).await;
    assert_eq!(queued().await.len(), 1, "only a status change is posted");
    // 3. A project with no channel: nothing.
    let quiet = uid(&pm.insert("Project", json!({"project_name": "Quiet", "company": w.cid})).await);
    let other = uid(&pm.insert("Task", json!({"subject": "Elsewhere", "project": quiet.to_string()})).await);
    pm.update("Task", other, json!({"status": "Working"})).await;
    assert_eq!(queued().await.len(), 1, "a project without a channel posts nothing");
    // 4. The first task's status changes again: a second call naming the new status.
    pm.update("Task", fix, json!({"status": "Pending Review"})).await;
    let jobs = queued().await;
    assert_eq!(jobs.len(), 2, "{jobs:?}");
    assert_eq!(jobs[1].1.as_deref(), Some(format!("{number} Fix login page: Pending Review (Website)").as_str()));
}

/// Projects' site called with nobody signed in (the feed) or as `who`: (status, content type, body text) or the error.
async fn site_get(w: &World, who: Option<&U>, path: &str) -> Result<(u16, String, String)> {
    let k = &w.admin.k;
    let site = k.hooks.site("projects").expect("projects' endpoints").clone();
    let req = ferrum_kernel::SiteRequest {
        tenant: w.admin.ctx.tenant,
        user: who.map(|u| u.ctx.clone()),
        method: "GET".into(),
        path: path.into(),
        query: Default::default(),
        headers: Default::default(),
        body: vec![],
        client_ip: "203.0.113.9".into(),
    };
    site.handle(k, req).await.map(|r| (r.status, r.content_type, String::from_utf8(r.body).unwrap()))
}

/// The site path of a feed link the action answered (`/api/site/{tenant}/projects/feed/….ics` → `/feed/….ics`).
fn feed_path(answer: &Value) -> String {
    let path = answer["path"].as_str().unwrap_or_else(|| panic!("a path: {answer}"));
    let file = path.rsplit_once("/projects/").unwrap_or_else(|| panic!("{path}")).1.to_string();
    let token = file.strip_prefix("feed/").and_then(|f| f.strip_suffix(".ics")).unwrap_or_else(|| panic!("{path}"));
    assert!(token.len() == 64 && token.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)), "{path}");
    format!("/{file}")
}

/// S2-PJ1: a project's dated tasks and milestones in any calendar, by a link that is shown once and can be replaced or
/// removed; nothing else of the site opens without signing in.
async fn a_projects_feed(w: &World) {
    let (admin, pm, vic) = (&w.admin, &reload(&w.users["pm"]).await, &reload(&w.users["vic"]).await);
    let k = &pm.k;
    let website = uid(&pm
        .insert("Project", json!({"project_name": "Feed Website", "company": w.cid, "proj_members": [{"person": "vic@acme.test", "project_role": "Viewer"}]}))
        .await);
    let task = |body: Value| {
        let mut b = json!({"project": website.to_string()});
        b.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
        async move { pm.insert("Task", b).await }
    };
    task(json!({"subject": "Design", "exp_start_date": "2026-01-05", "exp_end_date": "2026-01-09", "assigned_to": [{"user": "mia@acme.test"}]})).await;
    task(json!({"subject": "Launch", "is_milestone": true, "exp_end_date": "2026-01-15"})).await;
    task(json!({"subject": "Someday"})).await;
    let dropped = uid(&task(json!({"subject": "Dropped", "exp_end_date": "2026-01-20"})).await);
    pm.update("Task", dropped, json!({"status": "Cancelled"})).await;

    // a_projects_feed_lists_its_dated_tasks
    let made = pm.action("Project", website, "make_feed_link", json!({})).await;
    let first = feed_path(&made);
    let (status, kind, body) = site_get(w, None, &first).await.expect("the feed, with nobody signed in");
    assert_eq!(status, 200);
    assert!(kind.starts_with("text/calendar"), "{kind}");
    assert_eq!(body.matches("BEGIN:VEVENT").count(), 2, "{body}");
    for part in ["DTSTART;VALUE=DATE:20260105", "DTEND;VALUE=DATE:20260110", "DTSTART;VALUE=DATE:20260115", "DTEND;VALUE=DATE:20260116", "SUMMARY:Milestone: "]
    {
        assert!(body.contains(part), "{part}: {body}");
    }
    assert!(body.lines().any(|l| l.starts_with("SUMMARY:") && l.trim_end().ends_with("Design")), "{body}");
    assert!(body.lines().any(|l| l.starts_with("SUMMARY:Milestone: ") && l.contains("Launch")), "{body}");
    for absent in ["Someday", "Dropped", "@acme.test"] {
        assert!(!body.contains(absent), "{absent} is not in a feed: {body}");
    }
    // Only the token's hash is kept: the token is nowhere in the project's row.
    let token = first.trim_start_matches("/feed/").trim_end_matches(".ics").to_string();
    // As the workspace (row-level security): the project's row is read, and the token is nowhere in it.
    let mut tx = k.db.tenant_tx(admin.ctx.tenant).await.unwrap();
    let (rows, kept): (i64, i64) = sqlx::query_as(
        "select count(*), count(*) filter (where to_jsonb(e_project)::text like '%' || $2 || '%') from e_project where tenant_id = $1 and project_name = 'Feed Website'",
    )
    .bind(admin.ctx.tenant)
    .bind(&token)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!((rows, kept), (1, 0), "the token itself is never kept");

    // a_wrong_token_is_not_found
    let not_found = |r: &Result<(u16, String, String)>| matches!(r, Err(Error::NotFound(_)));
    let mut wrong = first.clone();
    let last = wrong.len() - ".ics".len() - 1;
    let swapped = if &wrong[last..=last] == "0" { "1" } else { "0" };
    wrong.replace_range(last..=last, swapped);
    assert!(not_found(&site_get(w, None, &wrong).await), "a changed character");
    let short = format!("/feed/{}.ics", &token[1..]);
    let upper = format!("/feed/{}.ics", token.to_uppercase());
    let bare = format!("/feed/{token}");
    for bad in [short, upper, bare] {
        assert!(not_found(&site_get(w, None, &bad).await), "{bad}");
    }
    let second = feed_path(&pm.action("Project", website, "make_feed_link", json!({})).await);
    assert!(not_found(&site_get(w, None, &first).await), "a new link stops the old one");
    assert_eq!(site_get(w, None, &second).await.expect("the new link").0, 200);
    let read = pm.get("Project", website).await;
    assert!(!read.contains_key("proj_feed_hash"), "the hash is not shown: {read:?}");
    assert!(read["proj_feed_made_on"].is_string(), "{read:?}");
    assert_eq!(pm.action("Project", website, "remove_feed_link", json!({})).await["removed"], json!(true));
    assert!(not_found(&site_get(w, None, &second).await), "a removed link answers not found");
    assert_eq!(pm.get("Project", website).await["proj_feed_made_on"], Value::Null);
    // Through the gate with one key: the link is answered once; the repeat makes no second token.
    let ask = || ferrum_kernel::capability::Invocation::new("projects.project.make_feed_link", json!({"id": website.to_string(), "params": {}})).key("feed:1");
    let once = k.invoke(&pm.ctx, ask()).await.expect("made");
    let again = k.invoke(&pm.ctx, ask()).await.expect("answered");
    assert!(!once.repeated && again.repeated);
    assert!(again.result.get("path").is_none_or(Value::is_null), "the link is shown once: {:?}", again.result);
    let third = feed_path(&once.result);
    assert_eq!(site_get(w, None, &third).await.expect("still the link").0, 200, "no second token was made");

    // who_may_make_a_feed_link
    assert!(denied(&vic.try_action("Project", website, "make_feed_link", json!({})).await), "a viewer makes no link");
    let template = uid(&pm.insert("Project", json!({"project_name": "Feed Template", "company": w.cid, "proj_is_template": true})).await);
    assert!(pm.try_action("Project", template, "make_feed_link", json!({})).await.is_err(), "a template has no feed");
    let r = site_get(w, None, "/tasks").await;
    assert!(matches!(&r, Err(Error::Unauthorized(m)) if m.contains("sign in first")), "{r:?}");
}

/// S2-PJ1, mail: a Comms inbound route that makes a task calls Projects' own create as the system with Comms' key per
/// message; the same message twice makes one task.
async fn an_email_route_makes_a_task(w: &World) {
    let pm = &reload(&w.users["pm"]).await;
    let k = &pm.k;
    let website = uid(&pm.find_one("Project", json!({"project_name": "Feed Website"})).await);
    let system = Ctx::system(pm.ctx.tenant, k.registry.schema(pm.ctx.tenant).await.unwrap());
    let key = format!("inbound:{}:<msg-1@test>", Uuid::now_v7());
    let ask = || {
        ferrum_kernel::capability::Invocation::new(
            "projects.task.create",
            json!({"values": {"subject": "Printer on floor 2 is down", "description": "It shows E-41.", "project": website.to_string()}}),
        )
        .key(key.clone())
    };
    let first = k.invoke(&system, ask()).await.expect("a task");
    let again = k.invoke(&system, ask()).await.expect("answered");
    assert!(!first.repeated && again.repeated);
    assert_eq!(first.result["id"], again.result["id"], "{:?} / {:?}", first.result, again.result);
    let made = pm.list("Task", json!({"project": website.to_string(), "subject": "Printer on floor 2 is down"})).await;
    assert_eq!(made.len(), 1, "one task a message");
    assert_eq!(made[0]["status"], json!("Open"), "the project's first status");
}
