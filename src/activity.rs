use crate::acp::ToolUpdate;

#[derive(Clone)]
pub struct Activity {
    pub id: Option<String>,
    pub title: String,
    pub status: String,
    pub log: String,
}

impl Activity {
    pub fn status_label(&self) -> &str {
        match self.status.as_str() {
            "pending" => "대기 중",
            "in_progress" => "실행 중",
            "completed" => "완료",
            "failed" => "실패",
            "상태 미제공" => "상태 미제공",
            other => other,
        }
    }
}

pub fn record(items: &mut Vec<Activity>, update: ToolUpdate) {
    let existing = update
        .id
        .as_ref()
        .and_then(|id| items.iter_mut().find(|item| item.id.as_ref() == Some(id)));
    if let Some(item) = existing {
        if let Some(title) = update.title {
            item.title = title;
        }
        if let Some(status) = update.status {
            item.status = status;
        }
        if !update.detail.is_empty() && item.log.chars().count() < 65_536 {
            item.log.push_str(&update.detail);
            if item.log.chars().count() > 65_536 {
                item.log =
                    item.log.chars().take(65_536).collect::<String>() + "\n… 출력이 잘렸습니다.";
            }
        }
    } else {
        items.push(Activity {
            id: update.id,
            title: update.title.unwrap_or_else(|| "도구 작업".into()),
            status: update.status.unwrap_or_else(|| "상태 미제공".into()),
            log: update.detail,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn merges_updates_only_for_matching_calls() {
        let mut tasks = Vec::new();
        let update = |id: Option<&str>, title: Option<&str>, status: Option<&str>, detail: &str| {
            ToolUpdate {
                id: id.map(str::to_owned),
                title: title.map(str::to_owned),
                status: status.map(str::to_owned),
                detail: detail.into(),
            }
        };
        record(
            &mut tasks,
            update(Some("a"), Some("read"), Some("in_progress"), "input"),
        );
        record(
            &mut tasks,
            update(Some("b"), Some("write"), Some("pending"), ""),
        );
        record(
            &mut tasks,
            update(Some("a"), None, Some("completed"), "output"),
        );
        record(&mut tasks, update(None, None, None, "unknown1"));
        record(&mut tasks, update(None, None, None, "unknown2"));
        assert_eq!(tasks.len(), 4);
        assert_eq!(tasks[0].title, "read");
        assert_eq!(tasks[0].status, "completed");
        assert_eq!(tasks[0].log, "inputoutput");
        assert_eq!(tasks[1].status, "pending");
    }
}
