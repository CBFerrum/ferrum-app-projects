//! Code changes (S14-5): a commit or a pull request a Git host sent through one of the package's connections is linked
//! to the tasks its title and text name by number (`TASK-00012`). Found again on every save, so an edited pull request
//! description re-links; a number that names no task is ignored.

use async_trait::async_trait;
use ferrum_domain::util::s;
use ferrum_kernel::{Doc, DocHook, HookCtx, Result};
use serde_json::{Value, json};
use uuid::Uuid;

/// The most task numbers one change is linked by.
const MAX_KEYS: usize = 20;

pub struct CodeChangeHook;

#[async_trait]
impl DocHook for CodeChangeHook {
    async fn before_validate(&self, hc: &mut HookCtx<'_>, doc: &mut Doc) -> Result<()> {
        let text = format!("{}\n{}", s(doc, "title").unwrap_or_default(), s(doc, "text").unwrap_or_default());
        let keys = task_keys(&text);
        let found: Vec<Uuid> = if keys.is_empty() {
            Vec::new()
        } else {
            sqlx::query_scalar("select id from e_task where tenant_id = $1 and number = any($2) order by number, id")
                .bind(hc.ctx.tenant)
                .bind(&keys)
                .fetch_all(&mut **hc.tx)
                .await?
        };
        doc.insert("tasks".into(), Value::Array(found.into_iter().map(|t| json!({"id": Uuid::now_v7().to_string(), "task": t.to_string()})).collect()));
        Ok(())
    }
}

/// The distinct words of `text` shaped like a task's number (`[A-Z][A-Z0-9]*-[0-9]+`, not inside a longer word), in
/// the order they first appear, at most [`MAX_KEYS`].
pub fn task_keys(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < b.len() && out.len() < MAX_KEYS {
        if !b[i].is_ascii_uppercase() || (i > 0 && word(b[i - 1])) {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < b.len() && (b[j].is_ascii_uppercase() || b[j].is_ascii_digit()) {
            j += 1;
        }
        let digits = j + 1;
        let mut end = digits;
        while end < b.len() && b[end].is_ascii_digit() {
            end += 1;
        }
        if j < b.len() && b[j] == b'-' && end > digits && (end == b.len() || !word(b[end])) {
            let key = text[i..end].to_string();
            if !out.contains(&key) {
                out.push(key);
            }
            i = end;
        } else {
            i = j;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::task_keys;

    #[test]
    fn numbers_are_found_once_in_order() {
        assert_eq!(task_keys("TASK-00012: fix login (TASK-3, TASK-00012)"), ["TASK-00012", "TASK-3"]);
        assert_eq!(task_keys("feature/TASK-7-retry\nCloses PRJ2-41."), ["TASK-7", "PRJ2-41"]);
    }

    #[test]
    fn other_words_are_not_numbers() {
        for text in ["", "task-1", "xTASK-1", "TASK-", "TASK-1a", "-12", "TASK_1", "ab-12", "9TASK-1"] {
            assert!(task_keys(text).is_empty(), "{text}: {:?}", task_keys(text));
        }
    }

    #[test]
    fn at_most_twenty() {
        let text: String = (1..=30).map(|n| format!("T-{n} ")).collect();
        let got = task_keys(&text);
        assert_eq!((got.len(), got[0].as_str(), got[19].as_str()), (20, "T-1", "T-20"));
    }
}
