//! End-to-end Projects test against a real PostgreSQL (`FERRUM_PROJECTS_TEST_DATABASE_URL`, default
//! `postgres://ferrum:ferrum@localhost:5432/ferrum_projects_test`). The database is reset first.
//!
//! A consultancy plans a time-and-materials and a fixed price project: task trees and dependencies
//! (with cycle and start refusals), timesheets with per-user rates, overlap checks (also under
//! concurrent submits), own-only access for staff, invoicing time and milestones (twice, after
//! deleting a draft, after cancelling), cancel/amend consistency, forced completion, the overdue
//! job and the three reports.

use chrono::{Duration, NaiveDate, Utc};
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

fn vid(v: &Value) -> Uuid {
    v["id"].as_str().unwrap().parse().unwrap()
}

fn field_error<T: std::fmt::Debug>(r: &Result<T>, field: &str, needle: &str) -> bool {
    matches!(r, Err(Error::Validation(e)) if e.iter().any(|f| f.field == field && f.message.contains(needle)))
}

fn invalid<T: std::fmt::Debug>(r: &Result<T>, needle: &str) -> bool {
    matches!(r, Err(Error::Invalid(m)) if m.contains(needle))
}

async fn fresh_kernel() -> Arc<Kernel> {
    let url = std::env::var("FERRUM_PROJECTS_TEST_DATABASE_URL").unwrap_or_else(|_| "postgres://ferrum:ferrum@localhost:5432/ferrum_projects_test".into());
    let db = Db::connect(DbConfig { url, max_connections: 10, ..Default::default() }).await.expect("connect");
    sqlx::raw_sql("drop schema if exists public cascade; create schema public;").execute(&db.pool).await.expect("reset");
    let mut packages = ferrum_domain::packages().expect("platform packages");
    packages.extend(ferrum_app_erp::packages().expect("ERP's packages"));
    packages.extend(ferrum_app_projects::packages().expect("app packages"));
    let catalog = Catalog::from_packages(packages).expect("catalog");
    let mut hooks = HookRegistry::default();
    ferrum_domain::register(&mut hooks);
    hooks.app("erp", &[], ferrum_app_erp::register);
    for source in ferrum_app_erp::reports() {
        ferrum_domain::reports::add_source(source);
    }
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
    async fn submit(&self, entity: &str, id: Uuid) -> Doc {
        self.k.submit(&self.ctx, entity, id, None).await.unwrap_or_else(|e| panic!("submit {entity}: {e:?}"))
    }
    async fn cancel(&self, entity: &str, id: Uuid) -> Doc {
        self.k.cancel(&self.ctx, entity, id, None).await.unwrap_or_else(|e| panic!("cancel {entity}: {e:?}"))
    }
    async fn get(&self, entity: &str, id: Uuid) -> Doc {
        self.k.get(&self.ctx, entity, id, false).await.unwrap_or_else(|e| panic!("get {entity}: {e:?}"))
    }
    async fn try_action(&self, entity: &str, id: Uuid, action: &str, params: Value) -> Result<Value> {
        self.k.run_action(&self.ctx, entity, id, action, params).await
    }
    async fn action(&self, entity: &str, id: Uuid, action: &str, params: Value) -> Value {
        self.try_action(entity, id, action, params).await.unwrap_or_else(|e| panic!("{entity}.{action}: {e:?}"))
    }
    async fn find_one(&self, entity: &str, filters: Value) -> Doc {
        let q = ListQuery { filters: ferrum_kernel::query::parse_filters(&filters).unwrap(), ..Default::default() };
        let page = self.k.list(&self.ctx, entity, &q).await.unwrap();
        assert_eq!(page.rows.len(), 1, "{entity} {filters}");
        page.rows[0].clone()
    }
    async fn report(&self, name: &str, params: &[(&str, String)]) -> Result<Value> {
        let p: HashMap<String, String> = params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        ferrum_domain::reports::run(&self.k, &self.ctx, name, &p).await
    }
}

#[test]
fn projects_end_to_end() {
    // Same runtime shape as the server: unoptimized async hook chains need more than 2 MiB.
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().thread_stack_size(16 << 20).build().unwrap();
    rt.block_on(async { tokio::spawn(scenario()).await.unwrap() });
}

async fn scenario() {
    let k = fresh_kernel().await;
    let tenant = k
        .create_tenant(NewTenant {
            slug: "acme".into(),
            name: "Acme Consulting".into(),
            admin_email: "admin@acme.test".into(),
            admin_password: "Correct-Horse-9".into(),
            admin_name: None,
            // With ERP: the connector invoices time and milestones.
            packages: vec!["projects".into(), "projects_erp".into()],
            settings: Some(json!({"fiscal_year_start_month": 4})),
        })
        .await
        .expect("tenant");
    let session = k.login("acme", "admin@acme.test", "Correct-Horse-9").await.expect("login");
    let admin = U { k: k.clone(), ctx: k.load_ctx(tenant, session.user, Some(session.token_version), "it".into()).await.expect("ctx") };
    // The package asks a project's manager to approve timesheets; this suite submits them straight away, as a workspace that switched it off.
    let off: ferrum_kernel::customize::NewCustomization =
        serde_json::from_value(json!({"entity": "Timesheet", "op": {"op": "set_approval", "on": "submit", "approval": null}})).unwrap();
    k.batch_customizations(&admin.ctx, vec![off], false).await.map_err(|(_, e)| e).expect("approval off");
    let mut users = HashMap::new();
    for (email, role) in [("alice", "Projects User"), ("bob", "Projects User"), ("pm", "Projects Manager"), ("acc", "Accounts Manager")] {
        let id = k.create_user(&admin.ctx, &format!("{email}@acme.test"), email, Some("Correct-Horse-9"), &[role.into()], false).await.expect("user");
        users.insert(email, U { k: k.clone(), ctx: k.load_ctx(tenant, id, None, "it".into()).await.expect("user ctx") });
    }
    let (alice, bob, pm, acc) = (&users["alice"], &users["bob"], &users["pm"], &users["acc"]);

    let today = Utc::now().date_naive();
    let (d1, d2, d3) = (today - Duration::days(3), today - Duration::days(2), today - Duration::days(1));
    let at = |day: NaiveDate, hm: &str| format!("{day}T{hm}:00Z");

    // ───────────── masters ─────────────
    let inr = admin.find_one("Currency", json!({"code": "INR"})).await;
    let company = admin.insert("Company", json!({"company_name": "Acme Consulting Pvt Ltd", "abbr": "AC", "default_currency": inr["id"]})).await;
    let cid = uid(&company).to_string();
    let company = admin.get("Company", uid(&company)).await;
    let globex = uid(&admin.insert("Customer", json!({"customer_name": "Globex"})).await).to_string();
    let services = admin.find_one("ItemGroup", json!({"group_name": "Services"})).await;
    let hour = admin.find_one("Uom", json!({"uom_name": "Hour"})).await;
    let service = |code: &str| json!({"item_code": code, "item_name": code, "item_group": services["id"], "stock_uom": hour["id"], "is_stock_item": false});
    let svc_dev = uid(&admin.insert("Item", service("SVC-DEV")).await).to_string();
    let svc_consult = uid(&admin.insert("Item", service("SVC-CONSULT")).await).to_string();
    let svc_fixed = uid(&admin.insert("Item", service("SVC-FIXED")).await).to_string();

    let dev = uid(&pm.insert("ActivityType", json!({"activity_type": "Development", "billing_rate": "100", "costing_rate": "60", "item": svc_dev})).await)
        .to_string();
    let consult =
        uid(&pm.insert("ActivityType", json!({"activity_type": "Consulting", "billing_rate": "150", "costing_rate": "80", "item": svc_consult})).await)
            .to_string();
    let internal = uid(&pm.insert("ActivityType", json!({"activity_type": "Internal", "costing_rate": "50"})).await).to_string();
    let stocked = admin.insert("Item", json!({"item_code": "WIDGET", "item_name": "Widget", "item_group": services["id"], "stock_uom": hour["id"]})).await;
    let r = pm.try_insert("ActivityType", json!({"activity_type": "Bad", "item": stocked["id"]})).await;
    assert!(field_error(&r, "item", "is_stock_item"), "a stock item cannot bill time: {r:?}");
    pm.insert("ActivityCost", json!({"user": "Alice@Acme.test", "activity_type": dev, "billing_rate": "120", "costing_rate": "70"})).await;
    let r = pm.try_insert("ActivityCost", json!({"user": "alice@acme.test", "activity_type": dev, "billing_rate": "130"})).await;
    assert!(matches!(r, Err(Error::Conflict(_))), "one rate per user and activity: {r:?}");
    let r = pm.try_insert("ActivityCost", json!({"user": "nobody@acme.test", "activity_type": dev, "billing_rate": "130"})).await;
    assert!(field_error(&r, "user", "no user"), "{r:?}");

    // ───────────── projects ─────────────
    let website = pm
        .insert(
            "Project",
            json!({"project_name": "Website", "company": cid, "customer": globex, "proj_billing_method": "Time and Materials",
                   "proj_project_manager": "pm@acme.test", "proj_estimated_hours": "60", "start_date": d1.to_string()}),
        )
        .await;
    let web = uid(&website);
    assert_eq!(website["proj_percent_complete_method"], json!("Task Progress"));
    assert_eq!(website["currency"], inr["id"], "fetched from the company");
    let r = pm.try_insert("Project", json!({"project_name": "No Value", "company": cid, "customer": globex, "proj_billing_method": "Fixed Price"})).await;
    assert!(field_error(&r, "proj_contract_value", "required") || field_error(&r, "proj_contract_value", "contract value"), "{r:?}");
    let r = pm.try_insert("Project", json!({"project_name": "Ghost PM", "company": cid, "proj_project_manager": "ghost@acme.test"})).await;
    assert!(field_error(&r, "proj_project_manager", "no user"), "{r:?}");
    let erp = uid(&pm
        .insert(
            "Project",
            json!({"project_name": "ERP Rollout", "company": cid, "customer": globex, "proj_billing_method": "Fixed Price",
                   "proj_contract_value": "10000", "proj_billing_item": svc_fixed}),
        )
        .await);

    // ───────────── tasks: tree, dependencies, starts ─────────────
    let task = |subject: &str, hours: &str, assignees: &[&str]| {
        json!({"subject": subject, "project": web.to_string(), "expected_hours": hours,
               "assigned_to": assignees.iter().map(|a| json!({"user": format!("{a}@acme.test")})).collect::<Vec<_>>()})
    };
    let design = uid(&pm.insert("Task", task("Design", "10", &["alice"])).await);
    let design_doc = pm.get("Task", design).await;
    assert_eq!(design_doc["company"], json!(cid), "company follows the project");
    let mut build_input = task("Build", "30", &["alice", "bob"]);
    build_input["depends_on"] = json!([{"task": design.to_string()}]);
    let build = uid(&pm.insert("Task", build_input).await);
    let mut test_input = task("Test", "20", &["bob"]);
    test_input["depends_on"] = json!([{"task": build.to_string()}]);
    let test = uid(&pm.insert("Task", test_input).await);
    let sub = uid(&pm.insert("Task", json!({"subject": "Wireframes", "project": web.to_string(), "parent_task": design.to_string()})).await);
    // Each person given a task hears of it once (the manager who gave them does not).
    let mut tx = pm.k.db.system_tx().await.expect("tx");
    let heard: Vec<(String, i64)> = sqlx::query_as(
        "select u.email, count(*) from notification n join app_user u on u.tenant_id = n.tenant_id and u.id = n.user_id \
         where n.kind = 'projects.assigned' group by u.email order by u.email",
    )
    .fetch_all(&mut *tx)
    .await
    .expect("notifications");
    tx.commit().await.expect("commit");
    assert_eq!(heard, vec![("alice@acme.test".to_string(), 2), ("bob@acme.test".to_string(), 2)]);
    // Home's My work: each person's open tasks, through the app's endpoint and their own rights.
    let work = |who: &U| {
        let site = who.k.hooks.site("projects").expect("projects' endpoints").clone();
        let req = ferrum_kernel::SiteRequest {
            tenant: who.ctx.tenant,
            user: Some(who.ctx.clone()),
            method: "GET".into(),
            path: "/work".into(),
            query: Default::default(),
            headers: Default::default(),
            body: vec![],
            client_ip: "203.0.113.9".into(),
        };
        let k = who.k.clone();
        async move { serde_json::from_slice::<serde_json::Value>(&site.handle(&k, req).await.expect("work").body).unwrap() }
    };
    let mine = work(alice).await;
    let titles: Vec<&str> = mine["items"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap()).collect();
    assert_eq!(titles.len(), 2, "{mine}");
    assert!(titles.contains(&"Design") && titles.contains(&"Build"), "{mine}");
    assert!(mine["items"][0]["url"].as_str().unwrap().starts_with("/open/Task/"));
    assert_eq!(work(acc).await["items"], json!([]), "nothing assigned, nothing to do");

    // The board's tasks: the project's, and with each what a list leaves out (the people on it and
    // what it waits for), read with the caller's own rights.
    let get = |who: &U, path: &str, query: serde_json::Value| {
        let site = who.k.hooks.site("projects").expect("projects' endpoints").clone();
        let req = ferrum_kernel::SiteRequest {
            tenant: who.ctx.tenant,
            user: Some(who.ctx.clone()),
            method: "GET".into(),
            path: path.into(),
            query: query.as_object().cloned().unwrap(),
            headers: Default::default(),
            body: vec![],
            client_ip: "203.0.113.9".into(),
        };
        let k = who.k.clone();
        async move { site.handle(&k, req).await.map(|r| serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()) }
    };
    let all = get(pm, "/tasks", json!({"project": web.to_string()})).await.expect("the board");
    let row =
        |name: &str| all["rows"].as_array().unwrap().iter().find(|r| r["subject"] == json!(name)).cloned().unwrap_or_else(|| panic!("no {name} in {all}"));
    let who = |name: &str| -> Vec<String> {
        let mut people: Vec<String> = row(name)["assigned_to"].as_array().unwrap().iter().map(|a| a["user"].as_str().unwrap().to_string()).collect();
        people.sort();
        people
    };
    assert_eq!(all["total"], json!(4));
    assert_eq!(who("Build"), ["alice@acme.test", "bob@acme.test"]);
    assert_eq!(who("Wireframes"), Vec::<String>::new());
    assert_eq!(row("Build")["depends_on"][0]["task"], json!(design.to_string()));
    assert_eq!(row("Test")["depends_on"][0]["task"], json!(build.to_string()));
    assert_eq!(row("Design")["depends_on"], json!([]));
    assert!(
        row("Design")["version"].as_i64().is_some() && row("Design")["number"].as_str().is_some_and(|n| n.starts_with("TASK-")),
        "the version and number a change needs: {all}"
    );
    let bobs = get(bob, "/tasks", json!({"project": web.to_string()})).await.expect("Bob's board");
    assert_eq!(
        (bobs["rows"].as_array().unwrap().len(), bobs["total"].clone()),
        (4, json!(4)),
        "an open project's board is every Projects User's to read: {bobs}"
    );
    assert!(matches!(get(pm, "/tasks", json!({})).await, Err(Error::Invalid(m)) if m.contains("project")), "a project is asked for");

    let r = pm.try_update("Task", design, json!({"depends_on": [{"task": test.to_string()}]})).await;
    assert!(field_error(&r, "depends_on", "cycle"), "indirect cycle design → test → build → design: {r:?}");
    let r = pm.try_update("Task", design, json!({"depends_on": [{"task": build.to_string()}]})).await;
    assert!(field_error(&r, "depends_on", "cycle"), "direct cycle: {r:?}");
    let r = pm.try_update("Task", design, json!({"depends_on": [{"task": design.to_string()}]})).await;
    assert!(field_error(&r, "task", "itself"), "{r:?}");
    let r = pm.try_update("Task", build, json!({"depends_on": [{"task": design.to_string()}, {"task": design.to_string()}]})).await;
    assert!(field_error(&r, "task", "twice"), "{r:?}");
    let r = pm.try_update("Task", design, json!({"parent_task": sub.to_string()})).await;
    assert!(field_error(&r, "parent_task", "cycle"), "the task tree refuses cycles too: {r:?}");
    let r = pm.try_update("Task", build, json!({"status": "Working"})).await;
    assert!(field_error(&r, "status", "until these tasks are completed"), "cannot start before Design is done: {r:?}");
    let r = pm.try_update("Task", design, json!({"status": "Completed"})).await;
    assert!(field_error(&r, "status", "sub-tasks"), "a parent closes after its sub-tasks: {r:?}");
    pm.update("Task", sub, json!({"status": "Completed"})).await;
    let done = pm.update("Task", design, json!({"status": "Completed"})).await;
    assert_eq!((dec(&done["progress"]), done["completed_on"].clone()), (n("100"), json!(today.to_string())));
    pm.update("Task", build, json!({"status": "Working", "progress": "50"})).await;
    // Tasks without sub-tasks only (Design is its Wireframes): (100 × 0 + 50 × 30 + 0 × 20) / 50 hours.
    assert_eq!(dec(&pm.get("Project", web).await["proj_percent_complete"]), n("30"));

    // Staff see and change the tasks assigned to them (owner_fields), and never billing.
    let seen: Vec<String> =
        bob.k.list(&bob.ctx, "Task", &ListQuery::default()).await.unwrap().rows.iter().map(|t| t["subject"].as_str().unwrap().to_string()).collect();
    assert_eq!(seen.len(), 4, "an open project's tasks are every Projects User's to read: {seen:?}");
    let r = bob.k.get(&bob.ctx, "Task", design, false).await;
    assert!(r.is_ok(), "Design is readable: {r:?}");
    let r = bob.try_update("Task", design, json!({"description": "bob was here"})).await;
    assert!(matches!(r, Err(Error::NotFound(_) | Error::Forbidden(_))), "but not Bob's to change: {r:?}");
    bob.update("Task", test, json!({"description": "Regression suite ready"})).await;
    alice.update("Task", design, json!({"description": "Signed off by the client"})).await;
    let r = alice.try_update("Task", build, json!({"billing_percent": "10"})).await;
    assert!(field_error(&r, "billing_percent", "not permitted"), "{r:?}");

    // The board's order: the rank is a decimal kept to the digit, set by whoever may change the task,
    // and tasks without one come after those that have it.
    bob.update("Task", test, json!({"rank": "1500.250000"})).await;
    pm.update("Task", build, json!({"rank": "1500.125000"})).await;
    assert_eq!(dec(&bob.get("Task", test).await["rank"]), n("1500.25"));
    let by_rank = ListQuery {
        filters: ferrum_kernel::query::parse_filters(&json!({"project": web.to_string()})).unwrap(),
        sort: Some("rank asc".into()),
        ..Default::default()
    };
    let order: Vec<String> = pm.k.list(&pm.ctx, "Task", &by_rank).await.unwrap().rows.iter().map(|t| t["subject"].as_str().unwrap().to_string()).collect();
    assert_eq!(order[..2], ["Build", "Test"], "ranked tasks first, in rank order: {order:?}");
    let r = bob.try_update("Task", design, json!({"rank": "1"})).await;
    assert!(matches!(r, Err(Error::NotFound(_))), "a card that is not his cannot be moved: {r:?}");

    // ───────────── timesheets ─────────────
    let ts1_input = json!({"company": cid, "time_logs": [
        {"activity_type": dev, "task": design.to_string(), "from_time": at(d1, "09:00"), "to_time": at(d1, "12:00")},
        {"activity_type": consult, "project": web.to_string(), "from_time": at(d1, "13:00"), "hours": "2.5"},
        {"activity_type": internal, "from_time": at(d1, "16:00"), "to_time": at(d1, "17:00")}]});
    let ts1 = alice.insert("Timesheet", ts1_input.clone()).await;
    let logs = ts1["time_logs"].as_array().unwrap().clone();
    assert_eq!(ts1["user"], json!("alice@acme.test"), "defaults to the signed-in user");
    assert_eq!(logs[0]["project"], json!(web.to_string()), "project derived from the task");
    assert_eq!((dec(&logs[0]["hours"]), dec(&logs[0]["billing_rate"]), dec(&logs[0]["billing_amount"])), (n("3"), n("120"), n("360")), "Alice's rate");
    assert_eq!(logs[1]["to_time"], json!(format!("{d1}T15:30:00.000Z")), "end derived from the hours");
    assert_eq!(dec(&logs[1]["billing_amount"]), n("375"));
    assert_eq!((logs[2]["is_billable"].clone(), dec(&logs[2]["billing_amount"])), (json!(false), Decimal::ZERO), "no project, not billable");
    assert!(logs[0].get("costing_rate").is_none() && ts1.get("total_costing_amount").is_none(), "staff do not see costing");
    assert_eq!((dec(&ts1["total_hours"]), dec(&ts1["total_billable_amount"]), ts1["status"].clone()), (n("6.5"), n("735"), json!("Draft")));
    let ts1_id = uid(&ts1);
    let costed = pm.get("Timesheet", ts1_id).await;
    assert_eq!(dec(&costed["total_costing_amount"]), n("460"), "3 × 70 + 2.5 × 80 + 1 × 50");
    // As a record page sends a row: its preview filled the billing hours and rate with 0 before
    // the row had its activity and times. Zero is not a choice; the defaults still apply.
    let paged = alice
        .insert("Timesheet", json!({"company": cid, "time_logs": [
            {"activity_type": dev, "task": design.to_string(), "from_time": at(d1, "18:00"), "to_time": at(d1, "19:30"), "billing_hours": "0", "billing_rate": "0"}]}))
        .await;
    let row = &paged["time_logs"][0];
    assert_eq!((dec(&row["billing_hours"]), dec(&row["billing_rate"]), dec(&row["billing_amount"])), (n("1.5"), n("120"), n("180")), "{row}");
    alice.k.delete(&alice.ctx, "Timesheet", uid(&paged), None).await.expect("discard the draft");

    let bad = |logs: Value| json!({"company": cid, "time_logs": logs});
    let r = alice
        .try_insert("Timesheet", bad(json!([{"activity_type": dev, "project": web.to_string(), "from_time": at(d1, "18:00"), "to_time": at(d1, "17:00")}])))
        .await;
    assert!(field_error(&r, "to_time", "after the start"), "{r:?}");
    let r = alice.try_insert("Timesheet", bad(json!([{"activity_type": dev, "project": erp.to_string(), "task": design.to_string(), "from_time": at(d1, "18:00"), "to_time": at(d1, "19:00")}]))).await;
    assert!(field_error(&r, "task", "another project"), "{r:?}");
    let r = alice
        .try_insert(
            "Timesheet",
            bad(json!([
            {"activity_type": dev, "project": web.to_string(), "from_time": at(d1, "18:00"), "to_time": at(d1, "20:00")},
            {"activity_type": dev, "project": web.to_string(), "from_time": at(d1, "19:00"), "to_time": at(d1, "21:00")}])),
        )
        .await;
    assert!(field_error(&r, "from_time", "overlaps time log 1"), "{r:?}");
    let r = alice
        .try_insert(
            "Timesheet",
            json!({"company": cid, "user": "bob@acme.test", "time_logs": [{"activity_type": dev, "from_time": at(d1, "18:00"), "hours": "1"}]}),
        )
        .await;
    assert!(matches!(r, Err(Error::Forbidden(_))), "staff record only their own time: {r:?}");

    let ts1 = alice.submit("Timesheet", ts1_id).await;
    assert_eq!(ts1["status"], json!("Submitted"));
    assert!(ts1["number"].as_str().unwrap().starts_with("TS-"));
    // The time logged on a task, line by line, through the app's endpoint and the caller's own rights.
    let on_design = get(pm, "/time", json!({"task": design.to_string()})).await.expect("time on Design");
    let lines = on_design["logs"].as_array().unwrap();
    assert_eq!(lines.len(), 1, "{on_design}");
    assert_eq!((dec(&lines[0]["hours"]), lines[0]["user"].clone(), lines[0]["docstatus"].clone()), (n("3"), json!("alice@acme.test"), json!(1)));
    assert_eq!(get(alice, "/time", json!({"task": design.to_string()})).await.unwrap()["logs"].as_array().unwrap().len(), 1, "her own time");
    assert_eq!(get(bob, "/time", json!({"task": design.to_string()})).await.unwrap()["logs"], json!([]), "not Bob's to see");
    assert!(matches!(get(pm, "/time", json!({})).await, Err(Error::Invalid(m)) if m.contains("task")));
    let p = pm.get("Project", web).await;
    assert_eq!(
        (dec(&p["proj_actual_hours"]), dec(&p["proj_costing_amount"]), dec(&p["proj_billable_amount"]), p["proj_actual_start_date"].clone()),
        (n("5.5"), n("410"), n("735"), json!(d1.to_string()))
    );
    assert_eq!(dec(&pm.get("Task", design).await["actual_hours"]), n("3"));

    let r = alice
        .try_insert("Timesheet", bad(json!([{"activity_type": dev, "project": web.to_string(), "from_time": at(d1, "11:00"), "to_time": at(d1, "12:30")}])))
        .await;
    assert!(field_error(&r, "from_time", "already submitted"), "Alice already booked 11:00-12:00: {r:?}");
    let ts3 = bob
        .insert("Timesheet", bad(json!([{"activity_type": dev, "task": build.to_string(), "from_time": at(d1, "09:00"), "to_time": at(d1, "11:00")}])))
        .await;
    assert_eq!(dec(&ts3["total_billable_amount"]), n("200"), "Bob has no own rate: the activity's 100");
    let ts3_id = uid(&ts3);
    bob.submit("Timesheet", ts3_id).await;
    let r = bob.k.get(&bob.ctx, "Timesheet", ts1_id, false).await;
    assert!(matches!(r, Err(Error::NotFound(_))), "Bob cannot see Alice's timesheet: {r:?}");
    let mine = bob.k.list(&bob.ctx, "Timesheet", &ListQuery::default()).await.unwrap();
    assert!(mine.rows.iter().all(|t| t["user"] == json!("bob@acme.test")) && mine.rows.len() == 1, "{:?}", mine.rows);
    // Time a manager records for Alice is Alice's (owner field `user`), not Bob's.
    let entered = pm
        .insert(
            "Timesheet",
            json!({"company": cid, "user": "alice@acme.test", "time_logs": [{"activity_type": internal, "from_time": at(d3, "13:00"), "hours": "1"}]}),
        )
        .await;
    let entered = uid(&entered);
    assert_eq!(alice.get("Timesheet", entered).await["user"], json!("alice@acme.test"), "Alice sees the timesheet entered for her");
    let hers = alice.k.list(&alice.ctx, "Timesheet", &ListQuery::default()).await.unwrap();
    assert!(hers.rows.iter().any(|t| t["id"] == json!(entered.to_string())), "and finds it in her list");
    assert!(matches!(bob.k.get(&bob.ctx, "Timesheet", entered, false).await, Err(Error::NotFound(_))));
    alice.k.delete(&alice.ctx, "Timesheet", entered, None).await.expect("Alice owns it, so she may discard the draft");

    // Two overlapping timesheets of one user submitted at the same moment: exactly one wins.
    let race = bad(json!([{"activity_type": consult, "project": web.to_string(), "from_time": at(d2, "09:00"), "to_time": at(d2, "10:00")}]));
    let (a, b) = (uid(&alice.insert("Timesheet", race.clone()).await), uid(&alice.insert("Timesheet", race).await));
    let (ra, rb) = tokio::join!(alice.k.submit(&alice.ctx, "Timesheet", a, None), alice.k.submit(&alice.ctx, "Timesheet", b, None));
    assert_eq!([ra.is_ok(), rb.is_ok()].iter().filter(|x| **x).count(), 1, "exactly one overlapping submit passes: {ra:?} / {rb:?}");
    let ts4 = bob
        .insert("Timesheet", bad(json!([{"activity_type": dev, "task": build.to_string(), "from_time": at(d2, "14:00"), "to_time": at(d2, "16:00")}])))
        .await;
    let ts4_id = uid(&ts4);
    bob.submit("Timesheet", ts4_id).await;
    let p = pm.get("Project", web).await;
    assert_eq!((dec(&p["proj_actual_hours"]), dec(&p["proj_costing_amount"]), dec(&p["proj_billable_amount"])), (n("10.5"), n("730"), n("1285")));
    assert_eq!(dec(&pm.get("Task", build).await["actual_hours"]), n("4"));
    // Time on a fixed price project is never billed by the hour.
    let ts5 = alice
        .insert("Timesheet", bad(json!([{"activity_type": dev, "project": erp.to_string(), "from_time": at(d3, "10:00"), "to_time": at(d3, "11:00")}])))
        .await;
    assert_eq!(ts5["time_logs"][0]["is_billable"], json!(false));
    alice.submit("Timesheet", uid(&ts5)).await;

    // ───────────── invoicing time ─────────────
    let r = alice.try_action("Timesheet", ts1_id, "make_sales_invoice", json!({})).await;
    assert!(matches!(r, Err(Error::Forbidden(_))), "staff cannot invoice: {r:?}");
    let draft = pm.action("Timesheet", ts1_id, "make_sales_invoice", json!({})).await;
    let si = acc.get("SalesInvoice", vid(&draft)).await;
    assert_eq!((dec(&si["net_total"]), si["project"].clone(), si["customer"].clone()), (n("735"), json!(web.to_string()), json!(globex)));
    let lines = si["items"].as_array().unwrap();
    assert_eq!(lines.len(), 2, "one line per activity and rate: {lines:?}");
    let dev_line = lines.iter().find(|l| l["item"] == json!(svc_dev)).unwrap();
    assert_eq!((dec(&dev_line["qty"]), dec(&dev_line["rate"]), dev_line["proj_time_logs"].as_array().unwrap().len()), (n("3"), n("120"), 1));
    assert_eq!(acc.get("Timesheet", ts1_id).await["status"], json!("Submitted"), "a draft bills nothing yet");
    let r = pm.try_action("Timesheet", ts1_id, "make_sales_invoice", json!({})).await;
    assert!(invalid(&r, "draft invoice"), "the logs are on the pending draft: {r:?}");
    pm.k.delete(&pm.ctx, "SalesInvoice", vid(&draft), None).await.expect("delete draft");
    let si1 = vid(&pm.action("Timesheet", ts1_id, "make_sales_invoice", json!({})).await);
    acc.submit("SalesInvoice", si1).await;
    // The timesheet's history names the invoice and the time it billed.
    let line = last_event(&admin, "Timesheet", ts1_id).await;
    assert_eq!((line["action"].clone(), line["diff"]["sales_invoice"].clone()), (json!("billed"), json!(si1.to_string())), "{line}");
    let ts1 = acc.get("Timesheet", ts1_id).await;
    assert!(line["diff"]["time_logs"].as_array().unwrap().contains(&ts1["time_logs"][0]["id"]), "{line}");
    assert_eq!((ts1["status"].clone(), dec(&ts1["per_billed"]), dec(&ts1["total_billed_amount"])), (json!("Billed"), n("100"), n("735")));
    assert!(ts1["time_logs"][0]["billed"] == json!(true) && ts1["time_logs"][0]["sales_invoice"] == json!(si1.to_string()));
    assert_eq!(dec(&pm.get("Project", web).await["proj_billed_amount"]), n("735"));
    let r = pm.try_action("Timesheet", ts1_id, "make_sales_invoice", json!({})).await;
    assert!(invalid(&r, "nothing to invoice"), "invoicing twice finds nothing: {r:?}");
    let r = alice.k.cancel(&alice.ctx, "Timesheet", ts1_id, None).await;
    assert!(invalid(&r, "cancel their sales invoice first"), "billed time cannot be cancelled: {r:?}");
    acc.cancel("SalesInvoice", si1).await;
    let line = last_event(&admin, "Timesheet", ts1_id).await;
    assert_eq!((line["action"].clone(), line["diff"]["sales_invoice"].clone()), (json!("unbilled"), json!(si1.to_string())), "{line}");
    let ts1 = acc.get("Timesheet", ts1_id).await;
    assert_eq!(
        (ts1["status"].clone(), ts1["time_logs"][0]["billed"].clone(), ts1["time_logs"][0]["sales_invoice"].clone()),
        (json!("Submitted"), json!(false), Value::Null)
    );
    assert_eq!(dec(&pm.get("Project", web).await["proj_billed_amount"]), Decimal::ZERO, "cancelling the invoice unbills the time");

    // The whole project up to a date, from the project itself.
    let r = alice.try_action("Project", web, "make_sales_invoice", json!({})).await;
    assert!(matches!(r, Err(Error::Forbidden(_))), "staff cannot invoice the project either: {r:?}");
    let si2 = pm.action("Project", web, "make_sales_invoice", json!({"to_date": d1.to_string()})).await;
    assert_eq!(si2["logs"], json!(3), "Alice's two logs and Bob's first; nothing after {d1}");
    let si2 = vid(&si2);
    let doc = acc.submit("SalesInvoice", si2).await;
    assert_eq!(dec(&doc["net_total"]), n("935"), "360 + 375 + 200");
    assert_eq!(doc["items"].as_array().unwrap().len(), 3, "Development at 120 and at 100 are separate lines");
    assert_eq!(acc.get("Timesheet", ts3_id).await["status"], json!("Billed"));
    assert_eq!(acc.get("Timesheet", ts4_id).await["status"], json!("Submitted"));
    acc.cancel("SalesInvoice", si2).await;

    // Billed once, under a race: two drafts billing the same time submitted at one moment. The first to lock the
    // timesheets bills it; the other then finds it billed. The timesheet is held locked until both submits wait on it.
    let first = pm.action("Project", web, "make_sales_invoice", json!({"to_date": d1.to_string()})).await;
    let first = acc.get("SalesInvoice", vid(&first)).await;
    let copy = |l: &Value| json!({"item": l["item"], "qty": l["qty"], "price_list_rate": l["price_list_rate"], "discount_percent": "0", "proj_time_logs": l["proj_time_logs"]});
    let second = admin
        .insert(
            "SalesInvoice",
            // A posting day a year earlier: another fiscal year, so another number series (SINV-{FY}-…). The two submits
            // then share no counter row (ERP's gapless numbering on submit, Ferrum crates/kernel/src/numbering.rs
            // `assign`, would otherwise make the second wait for the first): only Projects' own locks order them.
            json!({"company": first["company"], "customer": first["customer"], "project": first["project"], "currency": first["currency"],
                   "posting_date": (NaiveDate::parse_from_str(first["posting_date"].as_str().unwrap(), "%Y-%m-%d").unwrap() - Duration::days(365)).to_string(),
                   "items": first["items"].as_array().unwrap().iter().map(copy).collect::<Vec<_>>()}),
        )
        .await;
    let (first, second) = (uid(&first), uid(&second));
    // As the workspace (tenant rows are behind row-level security): a plain pool connection locks nothing.
    let mut hold = k.db.tenant_tx(tenant).await.unwrap();
    let holder: i32 = sqlx::query_scalar("select pg_backend_pid()").fetch_one(&mut *hold).await.unwrap();
    sqlx::query("select 1 from e_timesheet where tenant_id = $1 and id = $2 for update").bind(tenant).bind(ts3_id).execute(&mut *hold).await.unwrap();
    let submit = |si: Uuid| {
        let (k, ctx) = (acc.k.clone(), acc.ctx.clone());
        tokio::spawn(async move { k.submit(&ctx, "SalesInvoice", si, None).await })
    };
    let (a, b) = (submit(first), submit(second));
    for _ in 0..100 {
        // Both wait: on this lock, or the second on the first (which waits on this one).
        let waiting: i64 = sqlx::query_scalar(
            "select count(*) from pg_stat_activity where datname = current_database() and pid <> $1 and cardinality(pg_blocking_pids(pid)) > 0",
        )
        .bind(holder)
        .fetch_one(&k.db.pool)
        .await
        .unwrap();
        if waiting >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    hold.commit().await.unwrap();
    let (ra, rb) = (a.await.unwrap(), b.await.unwrap());
    assert_eq!([ra.is_ok(), rb.is_ok()].iter().filter(|x| **x).count(), 1, "one invoice bills the time: {ra:?} / {rb:?}");
    let (won, lost) = if ra.is_ok() { (first, second) } else { (second, first) };
    let r = if ra.is_ok() { rb } else { ra };
    assert!(invalid(&r, "already billed"), "{r:?}");
    assert_eq!(dec(&pm.get("Project", web).await["proj_billed_amount"]), n("935"), "billed once");
    acc.cancel("SalesInvoice", won).await;
    pm.k.delete(&pm.ctx, "SalesInvoice", lost, None).await.expect("delete the draft that lost");

    // What an invoice made by hand may not bill (the guards behind the invoice's own checks at save and submit).
    let log_of = |ts: Value| ts["time_logs"][0]["id"].as_str().unwrap().to_string();
    let billable_log = log_of(acc.get("Timesheet", ts3_id).await.into());
    let line = |logs: Value| json!({"item": svc_dev, "qty": "1", "price_list_rate": "100", "discount_percent": "0", "proj_time_logs": logs});
    let by_hand = |extra: Value, items: Vec<Value>| {
        let mut v = json!({"company": cid, "customer": globex, "project": web.to_string(), "items": items});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    };
    // an_invoice_bills_a_time_log_once: the same log on two lines is refused as it is saved
    let r = admin.try_insert("SalesInvoice", by_hand(json!({}), vec![line(json!([billable_log])), line(json!([billable_log]))])).await;
    assert!(field_error(&r, "proj_time_logs", "twice"), "one log, two lines: {r:?}");
    // a_draft_timesheet_is_never_billed: time on a timesheet not yet submitted
    let draft_ts = uid(&alice
        .insert("Timesheet", bad(json!([{"activity_type": dev, "project": web.to_string(), "from_time": at(d3, "22:00"), "to_time": at(d3, "23:00")}])))
        .await);
    let draft_log = log_of(acc.get("Timesheet", draft_ts).await.into());
    let si = uid(&admin.insert("SalesInvoice", by_hand(json!({}), vec![line(json!([draft_log]))])).await);
    let r = acc.k.submit(&acc.ctx, "SalesInvoice", si, None).await;
    assert!(invalid(&r, "is not submitted"), "a draft timesheet's time is not billed: {r:?}");
    pm.k.delete(&pm.ctx, "SalesInvoice", si, None).await.expect("delete the draft");
    alice.k.delete(&alice.ctx, "Timesheet", draft_ts, None).await.expect("delete the draft timesheet");
    // a_credit_note_bills_no_time: a return never marks time billed
    let si = uid(&admin.insert("SalesInvoice", by_hand(json!({"is_return": true}), vec![line(json!([billable_log]))])).await);
    let r = acc.k.submit(&acc.ctx, "SalesInvoice", si, None).await;
    assert!(invalid(&r, "credit note"), "a credit note bills no project time: {r:?}");
    pm.k.delete(&pm.ctx, "SalesInvoice", si, None).await.expect("delete the draft");
    assert_eq!(acc.get("Timesheet", ts3_id).await["time_logs"][0]["billed"], json!(false), "nothing was billed");

    // Cancel and amend keep the project figures exact.
    alice.cancel("Timesheet", ts1_id).await;
    let p = pm.get("Project", web).await;
    assert_eq!((dec(&p["proj_actual_hours"]), dec(&p["proj_costing_amount"]), dec(&p["proj_billable_amount"])), (n("5"), n("320"), n("550")));
    assert_eq!(dec(&pm.get("Task", design).await["actual_hours"]), Decimal::ZERO);
    let amended = alice.k.amend(&alice.ctx, "Timesheet", ts1_id).await.expect("amend");
    assert_eq!(amended["time_logs"][0]["billed"], json!(false));
    alice.submit("Timesheet", uid(&amended)).await;
    let p = pm.get("Project", web).await;
    assert_eq!((dec(&p["proj_actual_hours"]), dec(&p["proj_costing_amount"]), dec(&p["proj_billable_amount"])), (n("10.5"), n("730"), n("1285")));
    assert_eq!(dec(&pm.get("Task", design).await["actual_hours"]), n("3"));
    let si3 = vid(&pm.action("Project", web, "make_sales_invoice", json!({})).await);
    let doc = acc.submit("SalesInvoice", si3).await;
    assert_eq!(dec(&doc["net_total"]), n("1285"), "all the project's time, once");
    let p = pm.get("Project", web).await;
    assert_eq!(dec(&p["proj_billed_amount"]), n("1285"));
    assert_eq!(acc.get("Timesheet", ts4_id).await["status"], json!("Billed"));
    let r = pm.try_action("Project", web, "make_sales_invoice", json!({})).await;
    assert!(invalid(&r, "nothing to invoice"), "a fully billed project has nothing left: {r:?}");

    // time_marked_not_billable_is_never_invoiced_whatever_its_amount: the invoice reads `is_billable` itself, not only
    // a billing amount of nothing (proves the `l.is_billable` guard of the invoicing query).
    let ts = uid(&alice
        .insert("Timesheet", bad(json!([{"activity_type": dev, "project": web.to_string(), "from_time": at(d3, "20:00"), "to_time": at(d3, "21:00")}])))
        .await);
    alice.submit("Timesheet", ts).await;
    let mark = |billable: bool| {
        let k = k.clone();
        async move {
            let mut tx = k.db.tenant_tx(tenant).await.unwrap();
            let done = sqlx::query("update e_timesheet__time_logs set is_billable = $3, billing_amount = 50, billing_hours = 1, billing_rate = 50 where tenant_id = $1 and parent_id = $2")
                .bind(tenant)
                .bind(ts)
                .bind(billable)
                .execute(&mut *tx)
                .await
                .unwrap();
            assert_eq!(done.rows_affected(), 1, "the log is marked");
            tx.commit().await.unwrap();
        }
    };
    mark(false).await;
    let r = pm.try_action("Project", web, "make_sales_invoice", json!({})).await;
    assert!(invalid(&r, "nothing to invoice"), "time marked not billable is never invoiced, whatever its amount: {r:?}");
    mark(true).await;
    let draft = vid(&pm.action("Project", web, "make_sales_invoice", json!({})).await);
    assert_eq!(dec(&acc.get("SalesInvoice", draft).await["net_total"]), n("50"));
    pm.k.delete(&pm.ctx, "SalesInvoice", draft, None).await.expect("delete the draft");
    alice.cancel("Timesheet", ts).await;

    // ───────────── milestones on the fixed price project ─────────────
    let milestone = |subject: &str, pct: &str| json!({"subject": subject, "project": erp.to_string(), "is_milestone": true, "billing_percent": pct});
    let m1 = uid(&pm.insert("Task", milestone("Go-live", "40")).await);
    let r = pm.try_insert("Task", milestone("Hypercare", "70")).await;
    assert!(field_error(&r, "billing_percent", "110%"), "milestones cannot bill more than the contract: {r:?}");
    pm.insert("Task", milestone("Hypercare", "50")).await;
    // a_cancelled_milestone_is_never_invoiced (the action's condition does not look at the status; the invoice does)
    let dropped = uid(&pm.insert("Task", milestone("Dropped", "5")).await);
    pm.update("Task", dropped, json!({"status": "Cancelled"})).await;
    let r = pm.try_action("Task", dropped, "make_milestone_invoice", json!({})).await;
    assert!(invalid(&r, "cancelled"), "a cancelled milestone is not invoiced: {r:?}");
    pm.k.delete(&pm.ctx, "Task", dropped, None).await.expect("delete the dropped milestone");
    // a_milestone_share_is_rounded_to_the_currency: 33.33 % and 66.67 % of 1000.01 are 333.303333 and 666.706667;
    // each invoice line is the share at the currency's two places (333.30 and 666.71), and the two add up to the value.
    let odd = uid(&pm
        .insert(
            "Project",
            json!({"project_name": "Odd Value", "company": cid, "customer": globex, "proj_billing_method": "Fixed Price",
                   "proj_contract_value": "1000.01", "proj_billing_item": svc_fixed}),
        )
        .await);
    let mut shares = Vec::new();
    for (subject, pct, want) in [("Third", "33.33", "333.3"), ("Rest", "66.67", "666.71")] {
        let ms = uid(&pm.insert("Task", json!({"subject": subject, "project": odd.to_string(), "is_milestone": true, "billing_percent": pct})).await);
        let si = acc.get("SalesInvoice", vid(&pm.action("Task", ms, "make_milestone_invoice", json!({})).await)).await;
        assert_eq!((dec(&si["items"][0]["price_list_rate"]), dec(&si["net_total"])), (n(want), n(want)), "{subject}: {si:?}");
        shares.push((uid(&si), dec(&si["net_total"])));
    }
    assert_eq!(shares.iter().map(|s| s.1).sum::<Decimal>(), n("1000.01"), "the shares add up to the contract value");
    for (si, _) in shares {
        pm.k.delete(&pm.ctx, "SalesInvoice", si, None).await.expect("delete the draft");
    }
    let r = pm.try_insert("Task", json!({"subject": "Kickoff", "project": erp.to_string(), "billing_percent": "10"})).await;
    assert!(field_error(&r, "billing_percent", "only milestones"), "{r:?}");
    let r = pm.try_insert("Task", json!({"subject": "Extra", "project": web.to_string(), "is_milestone": true, "billing_percent": "10"})).await;
    assert!(field_error(&r, "billing_percent", "Fixed Price"), "{r:?}");
    let draft = vid(&pm.action("Task", m1, "make_milestone_invoice", json!({})).await);
    let si = acc.get("SalesInvoice", draft).await;
    assert_eq!((dec(&si["net_total"]), si["items"][0]["proj_milestone"].clone()), (n("4000"), json!(m1.to_string())));
    let r = pm.try_action("Task", m1, "make_milestone_invoice", json!({})).await;
    assert!(invalid(&r, "already bills this milestone"), "{r:?}");
    acc.submit("SalesInvoice", draft).await;
    let line = last_event(&admin, "Task", m1).await;
    assert_eq!(
        (line["action"].clone(), line["diff"]["sales_invoice"].clone(), dec(&line["diff"]["billed_amount"])),
        (json!("milestone_billed"), json!(draft.to_string()), n("4000")),
        "{line}"
    );
    let m = pm.get("Task", m1).await;
    assert_eq!((m["sales_invoice"].clone(), dec(&m["billed_amount"])), (json!(draft.to_string()), n("4000")));
    assert_eq!(dec(&pm.get("Project", erp).await["proj_billed_amount"]), n("4000"));
    let r = pm.try_action("Task", m1, "make_milestone_invoice", json!({})).await;
    assert!(invalid(&r, "already invoiced"), "a milestone is invoiced once: {r:?}");
    let r = pm.try_update("Task", m1, json!({"billing_percent": "45"})).await;
    assert!(field_error(&r, "billing_percent", "invoiced"), "{r:?}");
    acc.cancel("SalesInvoice", draft).await;
    let line = last_event(&admin, "Task", m1).await;
    assert_eq!((line["action"].clone(), line["diff"]["sales_invoice"].clone()), (json!("milestone_unbilled"), json!(draft.to_string())), "{line}");
    assert_eq!(pm.get("Task", m1).await["sales_invoice"], Value::Null);
    assert_eq!(dec(&pm.get("Project", erp).await["proj_billed_amount"]), Decimal::ZERO);
    let again = vid(&pm.action("Task", m1, "make_milestone_invoice", json!({})).await);
    acc.submit("SalesInvoice", again).await;

    // ───────────── an expense booked to the project ─────────────
    let je = acc
        .insert(
            "JournalEntry",
            json!({"company": cid, "accounts": [
                {"account": company["default_expense_account"], "debit": "500", "project": web.to_string()},
                {"account": company["default_cash_account"], "credit": "500"}]}),
        )
        .await;
    acc.submit("JournalEntry", uid(&je)).await;

    // ───────────── reports ─────────────
    let company_param = ("company", cid.clone());
    let pr = acc.report("project_profitability", std::slice::from_ref(&company_param)).await.expect("profitability");
    let row = |rep: &Value, project: &str| rep["rows"].as_array().unwrap().iter().find(|r| r["project"].as_str().unwrap().ends_with(project)).cloned().unwrap();
    let w = row(&pr, "Website");
    assert_eq!(
        (dec(&w["billed_revenue"]), dec(&w["timesheet_cost"]), dec(&w["expense_cost"]), dec(&w["margin"]), dec(&w["margin_pct"])),
        (n("1285"), n("730"), n("500"), n("55"), n("4.28")),
        "cancelled invoices do not count: {w}"
    );
    let e = row(&pr, "ERP Rollout");
    assert_eq!(
        (dec(&e["contract_value"]), dec(&e["billed_revenue"]), dec(&e["timesheet_cost"]), dec(&e["margin"]), dec(&e["margin_pct"])),
        (n("10000"), n("4000"), n("70"), n("3930"), n("98.25"))
    );
    assert_eq!(dec(&pr["totals"]["billed_revenue"]), n("5285"));
    let r = alice.report("project_profitability", std::slice::from_ref(&company_param)).await;
    assert!(matches!(r, Err(Error::Forbidden(_))), "staff do not see margins: {r:?}");

    let period = [company_param.clone(), ("from_date", d1.to_string()), ("to_date", today.to_string())];
    let ts = pm.report("timesheet_summary", &period).await.expect("timesheet summary");
    let line = |rep: &Value, user: &str, project: &str, activity: &str| {
        rep["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["user"] == json!(user) && r["project"].as_str().unwrap().ends_with(project) && r["activity_type"] == json!(activity))
            .cloned()
            .unwrap_or_else(|| panic!("no row {user}/{project}/{activity}: {}", rep["rows"]))
    };
    let ad = line(&ts, "alice@acme.test", "Website", "Development");
    assert_eq!((dec(&ad["hours"]), dec(&ad["billed_hours"]), dec(&ad["cost"]), dec(&ad["billable_amount"])), (n("3"), n("3"), n("210"), n("360")));
    let ac = line(&ts, "alice@acme.test", "Website", "Consulting");
    assert_eq!((dec(&ac["hours"]), dec(&ac["billed_amount"])), (n("3.5"), n("525")));
    let ai = line(&ts, "alice@acme.test", "(no project)", "Internal");
    assert_eq!((dec(&ai["hours"]), dec(&ai["billable_hours"]), dec(&ai["cost"])), (n("1"), Decimal::ZERO, n("50")));
    assert_eq!((dec(&ts["totals"]["hours"]), dec(&ts["totals"]["cost"]), dec(&ts["totals"]["billed_amount"])), (n("12.5"), n("850"), n("1285")));
    let own = bob.report("timesheet_summary", &period).await.expect("own summary");
    assert!(own["rows"].as_array().unwrap().iter().all(|r| r["user"] == json!("bob@acme.test")), "{}", own["rows"]);
    assert_eq!(dec(&own["totals"]["hours"]), n("4"));
    assert!(own["columns"].as_array().unwrap().iter().all(|c| c["name"] != json!("cost")) && own["rows"][0].get("cost").is_none(), "no costs for staff");

    // ───────────── completing the project ─────────────
    // What the actions read, their pages ask for: invoicing up to a day, a timesheet's project,
    // and whether completing cancels the open tasks.
    let asks = |entity: &str, action: &str| -> Vec<String> {
        let ent = pm.ctx.schema.entity(entity).unwrap();
        ent.def.actions.iter().find(|a| a.name == action).unwrap().params.iter().map(|p| p.name.clone()).collect()
    };
    for (entity, action, names) in
        [("Project", "make_sales_invoice", &["to_date"][..]), ("Timesheet", "make_sales_invoice", &["project", "to_date"]), ("Project", "complete", &["force"])]
    {
        assert_eq!(asks(entity, action), names, "{entity}.{action}");
    }
    let r = pm.try_update("Project", web, json!({"status": "Completed"})).await;
    assert!(field_error(&r, "status", "still open"), "Build and Test are open: {r:?}");
    let r = pm.try_action("Project", web, "complete", json!({})).await;
    assert!(invalid(&r, "still open"), "completing needs force while tasks are open: {r:?}");
    // "Yes", as the page's choice sends it.
    let out = pm.action("Project", web, "complete", json!({"force": "Yes"})).await;
    assert_eq!(out, json!({"status": "Completed", "cancelled_tasks": 2}));
    let done = pm.get("Project", web).await;
    assert_eq!(done["status"], json!("Completed"));
    let r = pm.try_action("Project", web, "complete", json!({"force": true})).await;
    assert!(invalid(&r, "not available"), "a completed project is not completed twice: {r:?}");
    assert_eq!(pm.get("Task", build).await["status"], json!("Cancelled"));
    assert_eq!(pm.get("Task", test).await["status"], json!("Cancelled"));
    assert_eq!(dec(&done["proj_percent_complete"]), n("100"), "cancelled tasks drop out of the progress");
    let r = alice
        .try_insert(
            "Timesheet",
            bad(json!([{"activity_type": dev, "project": web.to_string(), "from_time": at(today, "07:00"), "to_time": at(today, "08:00")}])),
        )
        .await;
    assert!(field_error(&r, "project", "completed"), "no time on a completed project: {r:?}");
    let r = pm.try_update("Task", design, json!({"description": "late edit"})).await;
    assert!(field_error(&r, "project", "reopen it"), "{r:?}");
    pm.update("Project", web, json!({"status": "Open"})).await;

    // ───────────── the overdue job ─────────────
    let mut late_input = task("Late", "5", &["bob"]);
    late_input["exp_end_date"] = json!((today + Duration::days(3)).to_string());
    let late = uid(&pm.insert("Task", late_input).await);
    let mut tx = k.db.tenant_tx(tenant).await.unwrap();
    sqlx::query("update e_task set exp_end_date = $3 where tenant_id = $1 and id = $2").bind(tenant).bind(late).bind(d3).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    ferrum_app_projects::maintenance(&k, tenant).await.expect("maintenance");
    assert_eq!(pm.get("Task", late).await["status"], json!("Overdue"));
    ferrum_app_projects::maintenance(&k, tenant).await.expect("maintenance is idempotent");
    assert_eq!(pm.get("Task", late).await["status"], json!("Overdue"));
    assert_eq!(pm.get("Task", design).await["status"], json!("Completed"), "closed tasks are left alone");

    let to = pm.report("task_overview", std::slice::from_ref(&company_param)).await.expect("task overview");
    let group = |project: &str, assignee: &str| {
        to["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["project"].as_str().unwrap().ends_with(project) && r["assignee"] == json!(assignee))
            .cloned()
            .unwrap_or_else(|| panic!("no row {project}/{assignee}: {}", to["rows"]))
    };
    let b_row = group("Website", "bob@acme.test");
    assert_eq!((b_row["open"].clone(), b_row["overdue"].clone(), dec(&b_row["planned_hours"])), (json!(1), json!(1), n("5")), "{b_row}");
    let a_row = group("Website", "alice@acme.test");
    assert_eq!((a_row["completed"].clone(), dec(&a_row["planned_hours"]), dec(&a_row["actual_hours"])), (json!(1), n("10"), n("3")), "{a_row}");
    assert_eq!(group("ERP Rollout", "(unassigned)")["open"], json!(2));
    assert_eq!((to["totals"]["tasks"].clone(), to["totals"]["completed"].clone(), to["totals"]["overdue"].clone()), (json!(5), json!(2), json!(1)));
    let mine = bob.report("task_overview", std::slice::from_ref(&company_param)).await.expect("own task overview");
    assert_eq!((mine["totals"]["tasks"].clone(), mine["totals"]["overdue"].clone()), (json!(1), json!(1)), "staff see only their tasks: {}", mine["rows"]);

    let moved = pm.update("Task", late, json!({"exp_end_date": (today + Duration::days(5)).to_string()})).await;
    assert_eq!(moved["status"], json!("Open"), "a new end date lifts Overdue");
    // (100 × 0 + 0 × 5) / 5 hours: the reopened project counts its new task, and Design is its Wireframes.
    assert_eq!(dec(&pm.get("Project", web).await["proj_percent_complete"]), n("0"));

    // ───────────── risks, issues and who decides a change ─────────────
    let risk = pm.insert("ProjectRisk", json!({"title": "The supplier may fold", "project": web.to_string(), "probability": "High", "impact": "Medium"})).await;
    assert_eq!(risk["exposure"], json!(6));
    assert_eq!(pm.update("ProjectRisk", uid(&risk), json!({"impact": "High"})).await["exposure"], json!(9), "worked out, not typed");
    let issue = pm.insert("ProjectIssue", json!({"title": "The API is down", "project": web.to_string(), "severity": "High"})).await;
    assert!(pm.try_update("ProjectIssue", uid(&issue), json!({"status": "Resolved"})).await.is_err(), "resolved needs saying how");

    let change = pm
        .insert(
            "ChangeRequest",
            json!({"title": "Add a checkout", "project": web.to_string(), "reason": "The client asked", "hours_impact": "40", "days_impact": 10}),
        )
        .await;
    let change = uid(&change);
    pm.submit("ChangeRequest", change).await;
    assert!(matches!(pm.try_action("ChangeRequest", change, "approve", json!({})).await, Err(Error::Forbidden(_))), "not by whoever raised it");
    let decided = admin.action("ChangeRequest", change, "approve", json!({"note": "Fine"})).await;
    assert_eq!(decided["decision"], json!("Approved"));
    let cr = pm.get("ChangeRequest", change).await;
    assert_eq!((cr["decided_by"].as_str(), cr["decision_note"].as_str()), (Some(admin.ctx.email.as_str()), Some("Fine")));
    assert!(admin.try_action("ChangeRequest", change, "reject", json!({})).await.is_err(), "decided once");
    assert_eq!(dec(&pm.get("Project", web).await["proj_estimated_hours"]), n("100"), "its 40 hours are the project's now");

    // ───────────── an approved change moves the plan, the money and the margin (FEO-029) ─────────────
    // The fixed price project's plan, then a variation that adds 20 hours, 1,500 of cost, 2,000 of
    // price and two weeks: the plan moves with it, and the plan before it is kept as the baseline.
    let ends = d1 + Duration::days(60);
    pm.update(
        "Project",
        erp,
        json!({"start_date": d1.to_string(), "end_date": ends.to_string(), "proj_estimated_cost": "6000", "proj_estimated_hours": "100", "budget": "6500"}),
    )
    .await;
    let raise = |project: Uuid, title: &str, more: Value| {
        let mut body = json!({"title": title, "project": project.to_string(), "reason": "The client asked"});
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let pm = &pm;
        async move {
            let id = uid(&pm.insert("ChangeRequest", body).await);
            pm.submit("ChangeRequest", id).await;
            id
        }
    };
    let variation = raise(erp, "Add a warehouse", json!({"hours_impact": "20", "cost_impact": "1500", "price_impact": "2000", "days_impact": 14})).await;
    admin.action("ChangeRequest", variation, "approve", json!({})).await;
    let p = pm.get("Project", erp).await;
    assert_eq!(
        (p["end_date"].clone(), dec(&p["proj_estimated_hours"]), dec(&p["proj_estimated_cost"]), dec(&p["budget"]), dec(&p["proj_contract_value"])),
        (json!((ends + Duration::days(14)).to_string()), n("120"), n("7500"), n("8000"), n("12000")),
        "{p:?}"
    );
    assert_eq!(
        (
            p["proj_baseline_end_date"].clone(),
            dec(&p["proj_baseline_hours"]),
            dec(&p["proj_baseline_cost"]),
            dec(&p["proj_baseline_budget"]),
            dec(&p["proj_baseline_value"])
        ),
        (json!(ends.to_string()), n("100"), n("6000"), n("6500"), n("10000")),
        "the plan as it was"
    );
    assert_eq!((p["proj_approved_changes"].clone(), p["proj_baselined_on"].clone()), (json!(1), json!(today.to_string())));
    // What is billed follows: the milestone still open bills its half of the new contract value.
    let hypercare = uid(&pm.find_one("Task", json!({"subject": "Hypercare"})).await);
    let si = acc.get("SalesInvoice", vid(&pm.action("Task", hypercare, "make_milestone_invoice", json!({})).await)).await;
    assert_eq!(dec(&si["net_total"]), n("6000"), "50% of 12,000");
    // So does the forecast margin: 12,000 less the 7,500 it is now expected to cost.
    let pr = acc.report("project_profitability", std::slice::from_ref(&company_param)).await.expect("profitability");
    let e = row(&pr, "ERP Rollout");
    assert_eq!((dec(&e["contract_value"]), dec(&e["estimated_cost"]), dec(&e["forecast_margin"])), (n("12000"), n("7500"), n("4500")));
    assert!(row(&pr, "Website")["forecast_margin"].is_null(), "time and materials has no price to forecast against");
    // A later change moves the plan again; the baseline stays the first one's.
    let shorter = raise(erp, "Fewer reports", json!({"days_impact": -4})).await;
    admin.action("ChangeRequest", shorter, "approve", json!({})).await;
    let p = pm.get("Project", erp).await;
    assert_eq!(
        (p["end_date"].clone(), p["proj_baseline_end_date"].clone(), p["proj_approved_changes"].clone()),
        (json!((ends + Duration::days(10)).to_string()), json!(ends.to_string()), json!(2))
    );
    // What a project cannot take is not approved: a price on time and materials, an end before the start.
    let priced = raise(web, "A price", json!({"price_impact": "100"})).await;
    let r = admin.try_action("ChangeRequest", priced, "approve", json!({})).await;
    assert!(field_error(&r, "price_impact", "fixed price"), "{r:?}");
    assert_eq!(pm.get("ChangeRequest", priced).await["decision"], json!("Pending"), "not decided");
    let backwards = raise(erp, "Back in time", json!({"days_impact": -200})).await;
    assert!(admin.try_action("ChangeRequest", backwards, "approve", json!({})).await.is_err(), "it would end before it starts");
    assert_eq!(pm.get("Project", erp).await["proj_approved_changes"], json!(2));

    // ───────────── who is planned for what ─────────────
    let monday = crate_week(today);
    let plan = |person: &str, hours: &str, days: i64| json!({"person": person, "project": web.to_string(), "from_date": monday.to_string(), "to_date": (monday + Duration::days(days)).to_string(), "hours_per_day": hours});
    assert!(
        pm.try_insert(
            "ResourceAllocation",
            json!({"person": "a@acme.test", "project": web.to_string(), "from_date": monday.to_string(), "to_date": (monday - Duration::days(1)).to_string()})
        )
        .await
        .is_err()
    );
    pm.insert("ResourceAllocation", plan("alice@acme.test", "6", 4)).await;
    pm.insert("ResourceAllocation", plan("Alice@acme.test", "4", 6)).await;
    pm.insert("ResourceAllocation", plan("bob@acme.test", "8", 4)).await;
    let load = pm
        .report("workload", &[company_param.clone(), ("from_date", monday.to_string()), ("to_date", (monday + Duration::days(6)).to_string())])
        .await
        .expect("workload");
    let rows = load["rows"].as_array().unwrap();
    let of = |who: &str| rows.iter().find(|r| r["person"] == json!(who)).unwrap();
    assert_eq!(
        (dec(&of("alice@acme.test")["hours"]), of("alice@acme.test")["over"].as_bool()),
        (n("50"), Some(true)),
        "however it was typed, and weekends count for nothing"
    );
    assert_eq!((dec(&of("bob@acme.test")["hours"]), of("bob@acme.test")["over"].as_bool()), (n("40"), Some(false)));
    // With a business calendar, its holiday that week is worked by nobody: planned hours and capacity
    // both leave it out (FEO-029).
    let mut tx = k.db.tenant_tx(tenant).await.unwrap();
    sqlx::query(
        "insert into logic_calendar (tenant_id, name, zone, weekends, holidays) values ($1, 'acme_india', 'Asia/Kolkata', '{sat,sun}', array[$2::date])",
    )
    .bind(tenant)
    .bind(monday + Duration::days(2))
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let week = [
        company_param.clone(),
        ("from_date", monday.to_string()),
        ("to_date", (monday + Duration::days(6)).to_string()),
        ("calendar", "acme_india".to_string()),
    ];
    let load = pm.report("workload", &week).await.expect("workload");
    let rows = load["rows"].as_array().unwrap();
    let of = |who: &str| rows.iter().find(|r| r["person"] == json!(who)).unwrap();
    assert_eq!(
        (dec(&of("alice@acme.test")["hours"]), dec(&of("alice@acme.test")["capacity"]), of("alice@acme.test")["over"].as_bool()),
        (n("40"), n("32"), Some(true))
    );
    assert_eq!(
        (dec(&of("bob@acme.test")["hours"]), dec(&of("bob@acme.test")["capacity"]), of("bob@acme.test")["over"].as_bool()),
        (n("32"), n("32"), Some(false))
    );
    let mut shorter_days = week.to_vec();
    shorter_days.push(("hours_per_day", "7".to_string()));
    let load = pm.report("workload", &shorter_days).await.expect("workload");
    let bob = load["rows"].as_array().unwrap().iter().find(|r| r["person"] == json!("bob@acme.test")).cloned().unwrap();
    assert_eq!((dec(&bob["capacity"]), bob["over"].as_bool()), (n("28"), Some(true)), "seven hours a day");
    let mut unknown = week.to_vec();
    unknown[3] = ("calendar", "nowhere".to_string());
    assert!(matches!(pm.report("workload", &unknown).await, Err(Error::Validation(_))), "a calendar that is not there");

    // ───────────── a portfolio ─────────────
    let portfolio = pm.insert("Portfolio", json!({"portfolio_name": "Digital", "projects": [{"project": web.to_string()}]})).await;
    let view = pm.report("portfolio_overview", &[company_param.clone(), ("portfolio", uid(&portfolio).to_string())]).await.expect("portfolio");
    let rows = view["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "only its projects: {view}");
    assert_eq!((rows[0]["project"].as_str(), rows[0]["open_risks"].as_i64(), rows[0]["open_issues"].as_i64()), (Some("Website"), Some(1), Some(1)));

    // ───────────── tasks that repeat ─────────────
    let weekly = pm
        .insert(
            "Task",
            json!({"subject": "Status report", "project": web.to_string(), "repeat": "Weekly", "repeat_until": (today + Duration::days(8)).to_string(),
            "exp_start_date": (today - Duration::days(1)).to_string(), "exp_end_date": today.to_string(), "assigned_to": [{"user": "alice@acme.test"}]}),
        )
        .await;
    ferrum_app_projects::maintenance(&k, tenant).await.expect("maintenance");
    let next = pm.find_one("Task", json!({"repeated_from": weekly["id"]})).await;
    assert_eq!((next["subject"].as_str(), next["exp_end_date"].as_str()), (Some("Status report"), Some((today + Duration::days(7)).to_string().as_str())));
    assert_eq!(pm.get("Task", uid(&next)).await["assigned_to"][0]["user"], json!("alice@acme.test"), "the same people");
    ferrum_app_projects::maintenance(&k, tenant).await.expect("a second run");
    pm.find_one("Task", json!({"repeated_from": weekly["id"]})).await;
    let mut tx = k.db.tenant_tx(tenant).await.unwrap();
    sqlx::query("update e_task set exp_end_date = $2, exp_start_date = $2 where tenant_id = $1 and id = $3")
        .bind(tenant)
        .bind(today)
        .bind(uid(&next))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    ferrum_app_projects::maintenance(&k, tenant).await.expect("maintenance");
    let q = ListQuery { filters: ferrum_kernel::query::parse_filters(&json!({"subject": "Status report"})).unwrap(), ..Default::default() };
    assert_eq!(k.list(&pm.ctx, "Task", &q).await.unwrap().rows.len(), 3, "the next from the latest, once");

    // ───────────── a completed project's last milestone ─────────────
    // Commonly invoiced after the project is completed: what an invoice bills is marked on the
    // milestone without saving it, which a closed project would refuse.
    let closing = uid(&pm
        .insert(
            "Project",
            json!({"project_name": "Closing", "company": cid, "customer": globex, "proj_billing_method": "Fixed Price",
                   "proj_contract_value": "1000", "proj_billing_item": svc_fixed}),
        )
        .await);
    let handover =
        uid(&pm.insert("Task", json!({"subject": "Handover", "project": closing.to_string(), "is_milestone": true, "billing_percent": "100"})).await);
    pm.update("Task", handover, json!({"status": "Completed"})).await;
    pm.action("Project", closing, "complete", json!({})).await;
    let last_si = vid(&pm.action("Task", handover, "make_milestone_invoice", json!({})).await);
    acc.submit("SalesInvoice", last_si).await;
    let h = pm.get("Task", handover).await;
    assert_eq!((h["sales_invoice"].clone(), dec(&h["billed_amount"])), (json!(last_si.to_string()), n("1000")));

    actions_keep_their_promises(&k, pm, alice, erp, web).await;

    projects_alone(&k).await;
    far_from_utc(&k).await;
    workspace_day(&k).await;
    overdue_upkeep_is_on_the_record(&k).await;
    two_upkeeps_at_once(&k).await;
    capacity_is_each_persons_own(&k).await;
}

/// Each of Projects' actions is in the catalog with what it returns and what done means, and an agent's repeat with
/// the same key is answered, not run twice.
async fn actions_keep_their_promises(k: &Arc<Kernel>, pm: &U, alice: &U, erp: Uuid, web: Uuid) {
    use ferrum_kernel::capability::Invocation;
    let catalog = k.catalog(&pm.ctx);
    let record = ["entity", "id", "number"];
    let timer = ["hours_added", "running"];
    let decision = ["decision"];
    let promised: [(&str, &[&str]); 15] = [
        ("projects.project.complete", &["cancelled_tasks", "status"]),
        ("projects.project.save_as_template", &["entity", "id", "number", "tasks"]),
        ("projects.project.create_from_template", &["entity", "id", "number", "tasks"]),
        ("projects.task.make_milestone_invoice", &record),
        ("projects.timesheet.start_timer", &timer),
        ("projects.timesheet.stop_timer", &timer),
        ("projects.change_request.approve", &decision),
        ("projects.change_request.reject", &decision),
        ("projects_erp.project.make_sales_invoice", &["entity", "id", "logs", "number"]),
        ("projects_erp.timesheet.make_sales_invoice", &["entity", "id", "logs", "number"]),
        ("projects.project.set_baseline", &["entity", "id", "number", "tasks"]),
        ("projects.sprint.start", &["committed_points", "committed_tasks", "state"]),
        ("projects.sprint.close", &["carried_over", "completed_points", "completed_tasks", "moved_to", "state"]),
        ("projects.task_import.check", &["problems", "rows", "state"]),
        ("projects.task_import.run", &["state", "tasks"]),
    ];
    for (id, keys) in promised {
        let c = catalog.iter().find(|c| c.id == id).unwrap_or_else(|| panic!("{id} is in the catalog"));
        assert_eq!(serde_json::to_value(c.effect).unwrap(), json!("transactional_action"), "{id}");
        assert!(!c.completion.trim().is_empty(), "{id} says what done means");
        let mut got: Vec<String> = c.output["properties"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
        got.sort();
        assert_eq!(got, keys, "{id} returns");
    }
    // The ids of records it names are links, so a screen or an agent can follow them.
    let link = |id: &str, field: &str| catalog.iter().find(|c| c.id == id).unwrap().output["properties"][field]["x-ferrum-link"].clone();
    assert_eq!(link("projects.project.set_baseline", "id"), json!("ProjectBaseline"));
    assert_eq!(link("projects.sprint.close", "moved_to"), json!("Sprint"));
    for id in ["projects.task.make_milestone_invoice", "projects_erp.project.make_sales_invoice", "projects_erp.timesheet.make_sales_invoice"] {
        assert_eq!(link(id, "id"), json!("SalesInvoice"), "{id}");
    }
    for id in ["projects.project.save_as_template", "projects.project.create_from_template"] {
        assert_eq!(link(id, "id"), json!("Project"), "{id}");
    }
    let rights = |id: &str| catalog.iter().find(|c| c.id == id).unwrap().permissions.clone();
    assert_eq!(rights("projects.project.complete"), ["Project:write"]);
    assert_eq!(rights("projects.change_request.approve"), ["ChangeRequest:submit"]);

    // The way an agent invoices a milestone: one draft, however often it asks with one key.
    let m = uid(&pm.insert("Task", json!({"subject": "Training", "project": erp.to_string(), "is_milestone": true, "billing_percent": "10"})).await);
    let drafts = || async {
        let q = ListQuery { filters: ferrum_kernel::query::parse_filters(&json!({"project": erp.to_string(), "docstatus": 0})).unwrap(), ..Default::default() };
        k.list(&pm.ctx, "SalesInvoice", &q).await.unwrap().rows.len()
    };
    let before = drafts().await;
    let ask = |task: Uuid| Invocation::new("projects.task.make_milestone_invoice", json!({"id": task.to_string()})).key("ms:1");
    let first = k.invoke(&pm.ctx, ask(m)).await.expect("invoiced");
    let again = k.invoke(&pm.ctx, ask(m)).await.expect("answered");
    assert!(!first.repeated && again.repeated);
    // The repeat's answer is not compared: the gate re-reads the receipt's record as a Task by the invoice's id
    // (Ferrum crates/kernel/src/capability.rs:679-686), so it answers null; reported to the platform.
    assert_eq!(drafts().await, before + 1, "one draft");
    let hypercare = uid(&pm.find_one("Task", json!({"subject": "Hypercare"})).await);
    let other = k.invoke(&pm.ctx, ask(hypercare)).await;
    assert_eq!(other.as_ref().map_err(Error::code).unwrap_err(), "input_changed", "{other:?}");
    // Alice may not make invoices, through the gate as on the page.
    let r = k.invoke(&alice.ctx, Invocation::new("projects_erp.project.make_sales_invoice", json!({"id": web.to_string(), "params": {}})).key("alice:1")).await;
    assert_eq!(r.as_ref().map_err(Error::code).unwrap_err(), "forbidden", "{r:?}");
}

/// The last line of a record's history.
async fn last_event(u: &U, entity: &str, id: Uuid) -> Value {
    u.k.audit_trail(&u.ctx, entity, id).await.expect("trail")["events"].as_array().unwrap().last().cloned().unwrap()
}

/// A workspace with Projects alone: its administrator, a company and a project.
async fn workspace(k: &Arc<Kernel>, slug: &str) -> (Uuid, U, Value, Uuid) {
    let tenant = k
        .create_tenant(NewTenant {
            slug: slug.into(),
            name: slug.into(),
            admin_email: format!("admin@{slug}.test"),
            admin_password: "Correct-Horse-9".into(),
            admin_name: None,
            packages: vec!["projects".into()],
            settings: None,
        })
        .await
        .expect("tenant");
    let session = k.login(slug, &format!("admin@{slug}.test"), "Correct-Horse-9").await.expect("login");
    let u = U { k: k.clone(), ctx: k.load_ctx(tenant, session.user, Some(session.token_version), "it".into()).await.expect("ctx") };
    let usd = u.find_one("Currency", json!({"code": "USD"})).await;
    let company = u.insert("Company", json!({"company_name": slug, "abbr": slug[..3].to_uppercase(), "default_currency": usd["id"]})).await["id"].clone();
    let project = uid(&u.insert("Project", json!({"project_name": "Upkeep", "company": company})).await);
    (tenant, u, company, project)
}

/// A task due in three days whose end has since moved to yesterday behind the app's back, so only upkeep can find it late.
async fn late_task(u: &U, project: Uuid) -> Uuid {
    let today = u.ctx.today();
    let task =
        uid(&u.insert("Task", json!({"subject": "Late", "project": project.to_string(), "exp_end_date": (today + Duration::days(3)).to_string()})).await);
    let mut tx = u.k.db.tenant_tx(u.ctx.tenant).await.unwrap();
    sqlx::query("update e_task set exp_end_date = $3 where tenant_id = $1 and id = $2")
        .bind(u.ctx.tenant)
        .bind(task)
        .bind(today - Duration::days(1))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    task
}

/// How many `Task.updated` events a task has raised.
async fn updated_events(k: &Kernel, tenant: Uuid, task: Uuid) -> i64 {
    let mut tx = k.db.system_tx().await.unwrap();
    let n = sqlx::query_scalar("select count(*) from outbox where tenant_id = $1 and topic = 'Task.updated' and record_id = $2")
        .bind(tenant)
        .bind(task)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    n
}

/// Upkeep moves a late task as a save by the system would: a new version, a line in its history and a `Task.updated`
/// event, once; and never to a late status its project's workflow does not hold.
async fn overdue_upkeep_is_on_the_record(k: &Arc<Kernel>) {
    let (tenant, u, company, project) = workspace(k, "ontime").await;
    let late = late_task(&u, project).await;
    let before = updated_events(k, tenant, late).await;
    ferrum_app_projects::maintenance(k, tenant).await.expect("maintenance");
    let t = u.get("Task", late).await;
    assert_eq!((t["status"].clone(), t["version"].as_i64()), (json!("Overdue"), Some(2)));
    let line = last_event(&u, "Task", late).await;
    assert!(line["action"] == json!("update") && line["diff"].get("status").is_some(), "{line}");
    assert_eq!(updated_events(k, tenant, late).await, before + 1, "one Task.updated");
    ferrum_app_projects::maintenance(k, tenant).await.expect("maintenance again");
    assert_eq!(u.get("Task", late).await["version"].as_i64(), Some(2), "moved once");
    assert_eq!(updated_events(k, tenant, late).await, before + 1, "and raised once");

    // A workflow without Overdue: a late task stays Open, as a save leaves it.
    let mut statuses = vec![];
    for name in ["Open", "Working", "Completed", "Cancelled"] {
        statuses.push(json!({"status": u.find_one("TaskStatus", json!({"status_name": name})).await["id"]}));
    }
    let short = u.insert("TaskWorkflow", json!({"workflow_name": "Short", "statuses": statuses})).await;
    let other = uid(&u.insert("Project", json!({"project_name": "Short", "company": company, "proj_task_workflow": short["id"]})).await);
    let stays = late_task(&u, other).await;
    ferrum_app_projects::maintenance(k, tenant).await.expect("maintenance");
    let t = u.get("Task", stays).await;
    assert_eq!((t["status"].clone(), t["version"].as_i64()), (json!("Open"), Some(1)), "not a status of its workflow");
}

/// Two upkeeps of one workspace at the same moment (two replicas): a late task is moved by one save, and a repeating
/// task makes one next occurrence.
async fn two_upkeeps_at_once(k: &Arc<Kernel>) {
    let (tenant, u, _, project) = workspace(k, "twice").await;
    let late = late_task(&u, project).await;
    let weekly =
        u.insert("Task", json!({"subject": "Weekly", "project": project.to_string(), "repeat": "Weekly", "exp_end_date": u.ctx.today().to_string()})).await;
    let (a, b) = tokio::join!(ferrum_app_projects::maintenance(k, tenant), ferrum_app_projects::maintenance(k, tenant));
    a.expect("one upkeep");
    b.expect("the other");
    let trail = k.audit_trail(&u.ctx, "Task", late).await.expect("trail");
    let updates = trail["events"].as_array().unwrap().iter().filter(|e| e["action"] == json!("update")).count();
    assert_eq!((u.get("Task", late).await["version"].as_i64(), updates), (Some(2), 1), "{trail}");
    let mut tx = k.db.tenant_tx(tenant).await.unwrap();
    let made: i64 = sqlx::query_scalar("select count(*) from e_task where tenant_id = $1 and repeated_from = $2")
        .bind(tenant)
        .bind(uid(&weekly))
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(made, 1, "one next occurrence");
}

/// What Projects calls today is the workspace's day, never UTC's. No clock is set: the workspace sits in a zone whose day
/// is not UTC's now, whatever the hour (Pago Pago before 10:00 UTC, Kiritimati after, as the platform's own suites do), so
/// a day taken from UTC is a day out. A task due yesterday there is late and one due today is not: on saving, for the
/// overdue job and in both reports; a task done is completed on the workspace's day.
async fn workspace_day(k: &Arc<Kernel>) {
    use chrono::Timelike;
    let zone = if chrono::Utc::now().hour() < 10 { "Pacific/Pago_Pago" } else { "Pacific/Kiritimati" };
    let tenant = k
        .create_tenant(NewTenant {
            slug: "faraway".into(),
            name: "Far Away".into(),
            admin_email: "admin@faraway.test".into(),
            admin_password: "Correct-Horse-9".into(),
            admin_name: None,
            packages: vec!["projects".into()],
            settings: Some(json!({"timezone": zone})),
        })
        .await
        .expect("tenant");
    let session = k.login("faraway", "admin@faraway.test", "Correct-Horse-9").await.expect("login");
    let ctx = k.load_ctx(tenant, session.user, Some(session.token_version), "it".into()).await.expect("ctx");
    let today = ctx.today();
    assert_ne!(today, chrono::Utc::now().date_naive(), "{zone}'s day is not UTC's");
    let u = U { k: k.clone(), ctx };
    let usd = u.find_one("Currency", json!({"code": "USD"})).await;
    let company = u.insert("Company", json!({"company_name": "Far Away", "abbr": "FA", "default_currency": usd["id"]})).await;
    let project = u.insert("Project", json!({"project_name": "Night Shift", "company": company["id"]})).await;
    let task = |subject: &str, end: chrono::NaiveDate| json!({"subject": subject, "project": project["id"], "exp_end_date": end.to_string()});
    let (late, due) = (u.insert("Task", task("Late", today - Duration::days(1))).await, u.insert("Task", task("Due", today)).await);
    assert_eq!((late["status"].clone(), due["status"].clone()), (json!("Overdue"), json!("Open")), "late on saving, on the workspace's day");
    let mut tx = k.db.tenant_tx(tenant).await.unwrap();
    sqlx::query(
        "update e_task t set task_status = s.id, status = 'Open' from e_task_status s where t.tenant_id = $1 and s.tenant_id = $1 and s.status_name = 'Open'",
    )
    .bind(tenant)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    ferrum_app_projects::maintenance(k, tenant).await.expect("maintenance");
    let status = |t: &Doc| u.get("Task", uid(t));
    assert_eq!((status(&late).await["status"].clone(), status(&due).await["status"].clone()), (json!("Overdue"), json!("Open")), "the overdue job");
    let co = ("company", company["id"].as_str().unwrap().to_string());
    let tasks = u.report("task_overview", std::slice::from_ref(&co)).await.expect("task overview");
    assert_eq!((tasks["totals"]["overdue"].clone(), tasks["meta"]["as_of"].clone()), (json!(1), json!(today.to_string())), "{tasks}");
    let portfolio = u.report("portfolio_overview", std::slice::from_ref(&co)).await.expect("portfolio overview");
    assert_eq!(portfolio["rows"][0]["overdue"], json!(1), "{portfolio}");
    let done = u.update("Task", uid(&due), json!({"status": "Completed"})).await;
    assert_eq!(done["completed_on"], json!(today.to_string()), "completed on the workspace's day");
}

/// A workspace five and a half hours ahead of UTC (Kolkata): time started at 03:00 on a Monday there is that Monday's, not
/// the Sunday it still is in UTC: the line's day, the timesheet's week and dates, the project's actual dates, and the
/// day the task's time list gives.
async fn far_from_utc(k: &Arc<Kernel>) {
    let tenant = k
        .create_tenant(NewTenant {
            slug: "east".into(),
            name: "East Projects".into(),
            admin_email: "admin@east.test".into(),
            admin_password: "Correct-Horse-9".into(),
            admin_name: None,
            packages: vec!["projects".into()],
            settings: Some(json!({"timezone": "Asia/Kolkata"})),
        })
        .await
        .expect("tenant");
    let session = k.login("east", "admin@east.test", "Correct-Horse-9").await.expect("login");
    let ctx = k.load_ctx(tenant, session.user, Some(session.token_version), "it".into()).await.expect("ctx");
    let off: ferrum_kernel::customize::NewCustomization =
        serde_json::from_value(json!({"entity": "Timesheet", "op": {"op": "set_approval", "on": "submit", "approval": null}})).unwrap();
    k.batch_customizations(&ctx, vec![off], false).await.map_err(|(_, e)| e).expect("approval off");
    let inr = k
        .list(&ctx, "Currency", &ListQuery { filters: ferrum_kernel::query::parse_filters(&json!({"code": "INR"})).unwrap(), ..Default::default() })
        .await
        .unwrap()
        .rows;
    let company =
        k.insert(&ctx, "Company", obj(json!({"company_name": "East Projects", "abbr": "EP", "default_currency": inr[0]["id"]}))).await.expect("company");
    let customer = k.insert(&ctx, "Customer", obj(json!({"customer_name": "Night Client"}))).await.expect("customer");
    let project =
        k.insert(&ctx, "Project", obj(json!({"project_name": "Cutover", "company": company["id"], "customer": customer["id"]}))).await.expect("project");
    let task = k.insert(&ctx, "Task", obj(json!({"subject": "Switch over", "project": project["id"]}))).await.expect("task");
    let activity = k.insert(&ctx, "ActivityType", obj(json!({"activity_type": "Night work", "costing_rate": "50"}))).await.expect("activity");
    // Monday 9 November, 03:00 to 05:00 in Kolkata: Sunday evening in UTC.
    let sheet = k
        .insert(
            &ctx,
            "Timesheet",
            obj(json!({"company": company["id"], "week_start": "2026-11-09", "time_logs": [
                {"activity_type": activity["id"], "task": task["id"], "from_time": "2026-11-08T21:30:00Z", "to_time": "2026-11-08T23:30:00Z"}]})),
        )
        .await
        .expect("Monday's time, in Monday's week");
    assert_eq!(
        (sheet["time_logs"][0]["day"].clone(), sheet["start_date"].clone(), sheet["end_date"].clone()),
        (json!("2026-11-09"), json!("2026-11-09"), json!("2026-11-09")),
        "the workspace's day, not UTC's"
    );
    k.submit(&ctx, "Timesheet", uid(&sheet), None).await.expect("submitted");
    let worked = k.get(&ctx, "Project", uid(&project), false).await.unwrap();
    assert_eq!((worked["proj_actual_start_date"].clone(), worked["proj_actual_end_date"].clone()), (json!("2026-11-09"), json!("2026-11-09")));
    // The task's time as its page reads it: the day as a day, the start as a moment.
    let site = k.hooks.site("projects").expect("projects' endpoints").clone();
    let req = ferrum_kernel::SiteRequest {
        tenant,
        user: Some(ctx.clone()),
        method: "GET".into(),
        path: "/time".into(),
        query: json!({"task": task["id"]}).as_object().cloned().unwrap(),
        headers: Default::default(),
        body: vec![],
        client_ip: "203.0.113.9".into(),
    };
    let time: Value = serde_json::from_slice(&site.handle(k, req).await.expect("the task's time").body).unwrap();
    assert_eq!((time["logs"][0]["day"].clone(), time["logs"][0]["at"].clone()), (json!("2026-11-09"), json!("2026-11-08T21:30:00+00:00")), "{time}");
}

fn crate_week(day: chrono::NaiveDate) -> chrono::NaiveDate {
    use chrono::Datelike;
    day - Duration::days(day.weekday().num_days_from_monday() as i64)
}

/// Projects in a workspace without ERP (Ferrum docs/plan/apps-ui.md §13): projects, tasks and
/// timesheets work; nothing of ERP is there, and nothing invoices.
async fn projects_alone(k: &Arc<Kernel>) {
    let tenant = k
        .create_tenant(NewTenant {
            slug: "solo".into(),
            name: "Solo Projects".into(),
            admin_email: "admin@solo.test".into(),
            admin_password: "Correct-Horse-9".into(),
            admin_name: None,
            packages: vec!["projects".into()],
            settings: None,
        })
        .await
        .expect("tenant");
    let session = k.login("solo", "admin@solo.test", "Correct-Horse-9").await.expect("login");
    let ctx = k.load_ctx(tenant, session.user, Some(session.token_version), "it".into()).await.expect("ctx");
    let mut packages = ctx.schema.packages.clone();
    packages.sort();
    assert_eq!(packages, ["contacts", "core", "parties", "project_records", "projects"]);
    for erp in ["SalesInvoice", "Account", "Item"] {
        assert!(ctx.schema.entity(erp).is_none(), "{erp} without ERP");
    }
    let project = ctx.schema.entity("Project").unwrap();
    assert!(project.field("customer").is_some() && project.field("proj_cost_center").is_none());
    assert!(project.def.actions.iter().all(|a| a.name != "make_sales_invoice"));
    let inr = k
        .list(&ctx, "Currency", &ListQuery { filters: ferrum_kernel::query::parse_filters(&json!({"code": "INR"})).unwrap(), ..Default::default() })
        .await
        .unwrap()
        .rows;
    let company = k
        .insert(&ctx, "Company", json!({"company_name": "Solo Projects", "abbr": "SP", "default_currency": inr[0]["id"]}).as_object().cloned().unwrap())
        .await
        .expect("company");
    let customer = k.insert(&ctx, "Customer", json!({"customer_name": "Client Co"}).as_object().cloned().unwrap()).await.expect("customer");
    let p = k
        .insert(&ctx, "Project", json!({"project_name": "Website", "company": company["id"], "customer": customer["id"]}).as_object().cloned().unwrap())
        .await
        .expect("project");
    let task = k.insert(&ctx, "Task", json!({"subject": "Design", "project": p["id"]}).as_object().cloned().unwrap()).await.expect("task");
    assert_eq!(task["project"], p["id"]);
    // Profitability without ERP: no invoices and no ledger to read, so nothing billed and no expense.
    let u = U { k: k.clone(), ctx };
    let pr = u.report("project_profitability", &[("company", company["id"].as_str().unwrap().to_string())]).await.expect("profitability without ERP");
    let row = &pr["rows"][0];
    assert_eq!((dec(&row["billed_revenue"]), dec(&row["expense_cost"]), pr["meta"]["ledger"].clone()), (Decimal::ZERO, Decimal::ZERO, json!(false)), "{pr}");
}

/// The workload weighs each person against their own week: their hours a week (Person) over the calendar's working
/// days, the report's hours a day for anyone without; a holiday lowers both. Task estimates load the people on a task
/// over its working days, unless an allocation of theirs names the task.
async fn capacity_is_each_persons_own(k: &Arc<Kernel>) {
    let (tenant, u, company, project) = workspace(k, "capacity").await;
    for who in ["alice", "bob"] {
        k.create_user(&u.ctx, &format!("{who}@capacity.test"), who, Some("Correct-Horse-9"), &["Projects User".into()], false).await.expect("user");
    }
    u.insert("ProjectPerson", json!({"user": "alice@capacity.test", "weekly_hours": "20"})).await;
    let monday = crate_week(u.ctx.today()) + Duration::days(7);
    let day = |n: i64| (monday + Duration::days(n)).to_string();
    let mut tx = k.db.tenant_tx(tenant).await.unwrap();
    sqlx::query("insert into logic_calendar (tenant_id, name, zone, weekends, holidays) values ($1, 'office', 'UTC', '{sat,sun}', array[$2::date])")
        .bind(tenant)
        .bind(monday + Duration::days(2))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    for who in ["alice", "bob"] {
        u.insert(
            "ResourceAllocation",
            json!({"person": format!("{who}@capacity.test"), "project": project.to_string(), "from_date": day(0), "to_date": day(4), "hours_per_day": "4"}),
        )
        .await;
    }
    let co = company.as_str().unwrap().to_string();
    let week = [("company", co), ("from_date", day(0)), ("to_date", day(6)), ("calendar", "office".to_string())];
    let load = || async {
        let r = u.report("workload", &week).await.expect("workload");
        let of = |who: &str| r["rows"].as_array().unwrap().iter().find(|x| x["person"] == json!(format!("{who}@capacity.test"))).cloned().unwrap_or_default();
        (of("alice"), of("bob"))
    };
    let (alice, bob) = load().await;
    assert_eq!(
        (dec(&alice["capacity"]), dec(&alice["hours"]), alice["over"].clone()),
        (n("16"), n("16"), json!(false)),
        "20 a week over 5 days, 4 worked: {alice}"
    );
    assert_eq!((dec(&bob["capacity"]), dec(&bob["hours"])), (n("32"), n("16")), "no Person record: 8 a day: {bob}");

    // Twelve hours Monday to Thursday for two people: three worked days, two hours each a day.
    let task = |subject: &str, hours: &str, dated: bool| {
        let mut t = json!({"subject": subject, "project": project.to_string(), "expected_hours": hours,
                           "assigned_to": [{"user": "alice@capacity.test"}, {"user": "bob@capacity.test"}]});
        if dated {
            t["exp_start_date"] = json!(day(0));
            t["exp_end_date"] = json!(day(3));
        }
        t
    };
    let build = uid(&u.insert("Task", task("Build", "12", true)).await);
    let (alice, bob) = load().await;
    assert_eq!((dec(&alice["task_hours"]), dec(&alice["hours"]), dec(&bob["task_hours"])), (n("6"), n("22"), n("6")), "{alice} {bob}");
    // A cancelled task and one without dates add nothing.
    let dropped = uid(&u.insert("Task", task("Dropped", "100", true)).await);
    u.update("Task", dropped, json!({"status": "Cancelled"})).await;
    u.insert("Task", task("Someday", "50", false)).await;
    let (alice, bob) = load().await;
    assert_eq!((dec(&alice["task_hours"]), dec(&bob["task_hours"])), (n("6"), n("6")), "{alice} {bob}");
    // An allocation of Alice's naming the task plans it: its estimate no longer counts for her.
    u.insert(
        "ResourceAllocation",
        json!({"person": "alice@capacity.test", "project": project.to_string(), "task": build.to_string(), "from_date": day(0), "to_date": day(0), "hours_per_day": "1"}),
    )
    .await;
    let (alice, bob) = load().await;
    assert_eq!((dec(&alice["task_hours"]), dec(&alice["hours"]), dec(&bob["task_hours"])), (n("0"), n("17"), n("6")), "{alice} {bob}");
}
