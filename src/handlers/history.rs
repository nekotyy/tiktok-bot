use crate::db::{
    history::{Entry, PAGE_SIZE},
    Database,
};
use crate::utils::formatters::format_file_size;
use teloxide::prelude::*;
use teloxide::types::LinkPreviewOptions;

pub fn allowed(msg: &Message, owner: i64) -> bool {
    owner > 0
        && msg.chat.is_private()
        && msg.chat.id.0 == owner
        && msg
            .from
            .as_ref()
            .is_some_and(|u| !u.is_bot && u.id.0 == owner as u64)
        && msg.sender_chat.is_none()
        && msg.via_bot.is_none()
        && msg.forward_origin().is_none()
}

// Limit by UTF-16 units, strip control characters and bidi overrides in external text.
fn clean(text: &str, max: usize) -> String {
    let mut result = String::new();
    let mut units = 0;
    for ch in text.chars() {
        let c = match ch {
            '\u{061c}'
            | '\u{200e}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => continue,
            c if c.is_control() || c.is_whitespace() => ' ',
            c => c,
        };
        units += c.len_utf16();
        if units > max {
            result.push('…');
            break;
        }
        result.push(c);
    }
    result.trim().to_owned()
}

fn chat_label(row: &Entry) -> String {
    match row.kind.as_str() {
        "legacy" => "Чат не записывался".to_owned(),
        "private" => "Личные сообщения".to_owned(),
        t if t.starts_with("inline:") => match t {
            "inline:group" | "inline:supergroup" => "Inline · группа без названия".to_owned(),
            "inline:private" | "inline:sender" => "Inline · личная переписка".to_owned(),
            "inline:channel" => "Inline · канал без названия".to_owned(),
            _ => "Inline · чат неизвестен".to_owned(),
        },
        _ => {
            let name = clean(row.chat_title.as_deref().unwrap_or("Группа"), 68);
            format!("{name} ({})", row.chat_id.unwrap_or_default())
        }
    }
}

pub fn render(rows: &[Entry], youtube: bool, page: u32) -> String {
    let filter = if youtube {
        "YouTube"
    } else {
        "Все площадки"
    };
    let mut text = format!("Загрузки · {filter} · МСК · стр. {page}");
    if rows.is_empty() {
        text.push_str("\nНет записей на этой странице.");
    }
    for row in rows.iter().take(PAGE_SIZE as usize) {
        let mut who = match row.username.as_deref().filter(|s| !s.is_empty()) {
            Some(name) => format!("@{}", clean(name, 40)),
            None => clean(row.display_name.as_deref().unwrap_or("Без имени"), 48),
        };
        if row.on_behalf {
            who = format!("От имени чата {who}");
        }
        let status = if !row.success {
            "Ошибка"
        } else if row.kind.starts_with("inline:") {
            "Inline-ответ"
        } else if row.kind == "legacy" {
            "Успешно"
        } else {
            "Отправлено"
        };
        let mut details = status.to_owned();
        if row.cached {
            details.push_str(" · кэш");
        }
        if let Some(size) = row.bytes.filter(|&s| s >= 0) {
            details.push_str(&format!(" · {}", format_file_size(size as u64)));
        }
        if let Some(d) = row.duration {
            details.push_str(&format!(" · {d} с"));
        }
        let title = clean(row.title.as_deref().unwrap_or(""), 76);
        text.push_str(&format!(
            "\n\n#{} · {} · {}\n{} ({}) → {}\n",
            row.id,
            row.msk,
            details,
            who,
            row.actor_id,
            chat_label(row)
        ));
        if !title.is_empty() {
            text.push_str(&title);
            text.push('\n');
        }
        text.push_str(&clean(&row.url, 200));
    }
    if rows.len() > PAGE_SIZE as usize {
        let arg = if youtube { "youtube " } else { "" };
        text.push_str(&format!(
            "\n\nДальше → /history {arg}{}",
            page.saturating_add(1)
        ));
    }
    if page == 1 {
        text.push_str("\n\n/history · /history youtube");
    }
    text
}

pub async fn show(
    bot: &Bot,
    msg: &Message,
    command: &str,
    db: &Database,
    owner: i64,
) -> anyhow::Result<()> {
    if !allowed(msg, owner) {
        return Ok(());
    }
    let mut args = command.split_whitespace().skip(1).peekable();
    let youtube = args
        .peek()
        .is_some_and(|s| s.eq_ignore_ascii_case("youtube"));
    if youtube {
        args.next();
    }
    let page = args
        .next()
        .unwrap_or("1")
        .parse::<u32>()
        .ok()
        .filter(|p| *p > 0);
    let text = if let (Some(page), None) = (page, args.next()) {
        let rows = db.history(youtube, page).await?;
        render(&rows, youtube, page)
    } else {
        "Команды\n/history\n/history 2\n/history youtube\n/history youtube 2".to_owned()
    };
    bot.send_message(msg.chat.id, text)
        .protect_content(true)
        .link_preview_options(LinkPreviewOptions {
            is_disabled: true,
            url: None,
            prefer_small_media: false,
            prefer_large_media: false,
            show_above_text: false,
        })
        .await?;
    Ok(())
}
