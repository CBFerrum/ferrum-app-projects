//! A project's calendar feed (S2-PJ1): its dated tasks and milestones as an iCalendar file at a link anyone who holds it
//! reads, with nobody signed in. The link carries a random token of which only the SHA-256 is kept on the project
//! (`proj_feed_hash`), so the route finds the project from the token and nothing that opens the feed is stored. Making
//! a new link stops the old one; removing it stops it too. A feed carries each task's number, title, days and status:
//! no description, people, addresses or amounts.

use chrono::{Duration, NaiveDate};
use ferrum_domain::util::{b, id, s, sys};
use ferrum_kernel::{Ctx, Doc, Error, Filter, HookCtx, Kernel, ListQuery, Op, Result, SiteRequest, SiteResponse, audit};
use icalendar::{Calendar, Component, Event, EventLike};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// The most events one feed carries.
// ponytail: 2000 events a feed; page it when a project has more dated tasks.
const MAX_EVENTS: u32 = 2000;

fn digest(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

/// `make_feed_link`: a new token, its hash kept on the project (any earlier link stops), the path answered once.
pub(crate) async fn make(hc: &mut HookCtx<'_>, doc: &Doc) -> Result<Value> {
    let pid = id(doc, "id").ok_or_else(|| Error::internal("project without id"))?;
    if b(doc, "proj_is_template") {
        return Err(Error::invalid("a template has no calendar feed"));
    }
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let values = Doc::from_iter([("proj_feed_hash".to_string(), json!(digest(&token))), ("proj_feed_made_on".to_string(), json!(hc.ctx.today().to_string()))]);
    hc.kernel.set_values_tx(&sys(hc.ctx), hc.tx, "Project", pid, values).await?;
    audit::record(hc.tx, hc.ctx, "Project", pid, "feed_link_made", None, json!({})).await?;
    Ok(json!({"path": format!("/api/site/{}/projects/feed/{token}.ics", hc.ctx.tenant)}))
}

/// `remove_feed_link`: the project keeps no link; the old one answers not found.
pub(crate) async fn remove(hc: &mut HookCtx<'_>, doc: &Doc) -> Result<Value> {
    let pid = id(doc, "id").ok_or_else(|| Error::internal("project without id"))?;
    let values = Doc::from_iter([("proj_feed_hash".to_string(), Value::Null), ("proj_feed_made_on".to_string(), Value::Null)]);
    hc.kernel.set_values_tx(&sys(hc.ctx), hc.tx, "Project", pid, values).await?;
    audit::record(hc.tx, hc.ctx, "Project", pid, "feed_link_removed", None, json!({})).await?;
    Ok(json!({"removed": true}))
}

/// `GET feed/{token}.ics`, nobody signed in. A wrong, old or removed link, or a template, answers the same not found.
pub(crate) async fn serve(k: &Kernel, req: &SiteRequest, file: &str) -> Result<SiteResponse> {
    let gone = || Error::NotFound("not found".into());
    let token = file.strip_suffix(".ics").ok_or_else(gone)?;
    if token.len() != 64 || !token.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
        return Err(gone());
    }
    let schema = k.registry.schema(req.tenant).await?;
    if schema.entity("Task").is_none() {
        return Err(gone());
    }
    let mut ctx = Ctx::system(req.tenant, schema);
    ctx.request_id = format!("projects-feed-{}", Uuid::now_v7());
    // ponytail: a filter over the workspace's projects, no index; add one (package SQL) when a workspace holds tens of
    // thousands of projects.
    let q = ListQuery {
        filters: vec![Filter::eq("proj_feed_hash", digest(token))],
        fields: Some(vec!["project_name".into(), "proj_is_template".into()]),
        limit: Some(2),
        ..Default::default()
    };
    let found = k.list(&ctx, "Project", &q).await?.rows;
    let [project] = found.as_slice() else { return Err(gone()) };
    if b(project, "proj_is_template") {
        return Err(gone());
    }
    let pid = id(project, "id").ok_or_else(gone)?;
    let q = ListQuery {
        filters: vec![
            Filter::eq("project", pid.to_string()),
            Filter { field: "exp_end_date".into(), op: Op::Is, value: json!("set") },
            Filter { field: "status_category".into(), op: Op::Ne, value: json!("Cancelled") },
        ],
        fields: Some(["number", "subject", "exp_start_date", "exp_end_date", "is_milestone", "status"].map(String::from).to_vec()),
        sort: Some("exp_end_date asc".into()),
        limit: Some(MAX_EVENTS),
        ..Default::default()
    };
    let tasks = k.list(&ctx, "Task", &q).await?.rows;
    let mut cal = Calendar::new();
    cal.name(s(project, "project_name").unwrap_or_default());
    for t in &tasks {
        let day = |f: &str| s(t, f).and_then(|v| NaiveDate::parse_from_str(v.get(..10).unwrap_or(v), "%Y-%m-%d").ok());
        let Some(end) = day("exp_end_date") else { continue };
        let milestone = b(t, "is_milestone");
        let start = if milestone { end } else { day("exp_start_date").filter(|d| *d <= end).unwrap_or(end) };
        let what = format!("{} {}", s(t, "number").unwrap_or_default(), s(t, "subject").unwrap_or_default());
        let mut event = Event::new();
        event
            .uid(&format!("task-{}@{}", s(t, "id").unwrap_or_default(), req.tenant))
            .summary(&if milestone { format!("Milestone: {what}") } else { what })
            .starts(start)
            .ends(end + Duration::days(1))
            .description(s(t, "status").unwrap_or_default());
        cal.push(event.done());
    }
    let mut r = SiteResponse::text(200, "text/calendar; charset=utf-8", cal.done().to_string());
    r.headers.push(("cache-control".into(), "private, max-age=300".into()));
    r.headers.push(("x-content-type-options".into(), "nosniff".into()));
    Ok(r)
}
