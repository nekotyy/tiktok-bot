use serde_json::{json, Value};
use teloxide::types::{InlineQuery, Message};
use teloxide::Bot;
use tiktok_bot::db::{
    history::{DownloadOrigin, PAGE_SIZE},
    Database,
};
use tiktok_bot::handlers::history::{allowed, render, show};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn request(chat: Value) -> Message {
    serde_json::from_value(json!({
        "message_id":4,"from":{"id":42,"first_name":"Тест","username":"tester","is_bot":false},
        "date":1700000000,"text":"/history","chat":chat
    }))
    .unwrap()
}
fn private() -> Message {
    request(json!({"id":42,"type":"private","first_name":"Тест"}))
}
fn group() -> Message {
    request(json!({"id":-111,"type":"supergroup","title":"Общий чат"}))
}

#[test]
fn report_requires_private_owner_and_sender() {
    let mut m = private();
    assert!(allowed(&m, 42));
    assert!(!allowed(&m, 0));
    assert!(!allowed(&m, 24));
    assert!(!allowed(&group(), 42));
    m.from.as_mut().unwrap().id.0 = 24;
    assert!(!allowed(&m, 42));
    m.from = None;
    assert!(!allowed(&m, 42));
    let mut m = private();
    m.sender_chat = Some(group().chat);
    assert!(!allowed(&m, 42));
}

#[tokio::test]
async fn metadata_survives_rename_and_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("test.db");
    let db = Database::new(&path).unwrap();
    assert!(db.add_user(42, Some("tester".into()), None, None).await);
    let req = DownloadOrigin::message(&group()).media(Some("Мой ролик"), true);
    assert!(
        db.log_download(
            req,
            "https://youtu.be/example".into(),
            true,
            Some(300),
            Some(9),
            None
        )
        .await
    );
    assert!(db.add_user(42, Some("updated".into()), None, None).await);
    assert!(
        db.log_download(
            DownloadOrigin::message(&private()),
            "https://vm.tiktok.com/abc/".into(),
            false,
            None,
            None,
            Some("failed".into())
        )
        .await
    );
    drop(db);
    let db = Database::new(&path).unwrap();
    let rows = db.history(false, 1).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].kind, "private");
    assert!(!rows[0].success);
    assert_eq!(rows[0].chat_id, Some(42));
    assert!(rows[1].success && rows[1].cached);
    assert_eq!(rows[1].chat_id, Some(-111));
    assert_eq!(rows[1].chat_title.as_deref(), Some("Общий чат"));
    assert_eq!(rows[1].username.as_deref(), Some("tester"));
    assert_eq!(rows[1].title.as_deref(), Some("Мой ролик"));
    assert_eq!(db.get_user_stats(42).await.unwrap().total_downloads, 1);
    let youtube = db.history(true, 1).await.unwrap();
    assert_eq!(youtube.len(), 1);
    let text = render(&youtube, true, 1);
    for marker in [
        "@tester",
        "Общий чат",
        "Мой ролик",
        "https://youtu.be/example",
        "кэш",
    ] {
        assert!(text.contains(marker));
    }
}

#[tokio::test]
async fn inline_and_anonymous_never_invent_an_identity() {
    let temp = tempfile::tempdir().unwrap();
    let db = Database::new(temp.path().join("db")).unwrap();
    db.add_user(42, Some("must_not_leak".into()), None, None)
        .await;
    let q: InlineQuery = serde_json::from_value(json!({
        "id":"a","from":{"id":42,"first_name":"Ann","is_bot":false},
        "query":"x","offset":"","chat_type":"group"
    }))
    .unwrap();
    assert!(
        db.log_download(
            DownloadOrigin::inline(&q),
            "https://youtu.be/a".into(),
            true,
            None,
            None,
            None
        )
        .await
    );
    let mut msg = group();
    msg.sender_chat = Some(msg.chat.clone());
    assert!(
        db.log_download(
            DownloadOrigin::message(&msg),
            "https://youtu.be/b".into(),
            true,
            None,
            None,
            None
        )
        .await
    );
    let r = db.history(true, 1).await.unwrap();
    assert!(r[0].on_behalf);
    assert_eq!(r[0].actor_id, -111);
    assert_eq!(r[1].kind, "inline:group");
    assert_eq!(r[1].chat_id, None);
    assert_eq!(r[1].chat_title, None);
    let output = render(&r, true, 1);
    assert!(!output.contains("must_not_leak"));
    assert!(output.contains("Inline"));
    assert!(output.contains("От имени чата"));
}

#[tokio::test]
async fn old_database_and_pagination() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("db");
    let old = Database::new(&path).unwrap();
    old.add_user(42, None, Some("Legacy".into()), None).await;
    old.log_download(42, "https://youtu.be/old".into(), true, None, None, None)
        .await;
    drop(old);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("DROP VIEW download_history; DROP TABLE download_context;")
        .unwrap();
    let db = Database::new(&path).unwrap();
    let mut m = group();
    m.from.as_mut().unwrap().first_name = "🟠".repeat(90);
    for _ in 0..PAGE_SIZE {
        let o = DownloadOrigin::message(&m).media(Some(&"\n\u{202e}🎥".repeat(140)), false);
        assert!(
            db.log_download(
                o,
                format!("https://www.youtube.com/shorts/{}", "a".repeat(500)),
                true,
                Some(200),
                Some(5),
                None
            )
            .await
        );
    }
    let text = render(&db.history(true, 1).await.unwrap(), true, 1);
    assert!(text.contains("/history youtube 2"));
    assert!(!text.contains('\u{202e}'));
    assert!(text.encode_utf16().count() < 4096);
    let older = db.history(true, 2).await.unwrap();
    assert_eq!(older.len(), 1);
    assert!(render(&older, true, 2).contains("Чат не записывался"));
    assert_eq!(older[0].display_name.as_deref(), Some("Legacy"));
    assert!(db.history(true, 3).await.unwrap().is_empty());
}

#[tokio::test]
async fn history_response_goes_only_to_the_owner() {
    let temp = tempfile::tempdir().unwrap();
    let db = Database::new(temp.path().join("db")).unwrap();
    db.add_user(42, None, None, None).await;
    db.log_download(
        DownloadOrigin::message(&group()),
        "https://youtu.be/test".into(),
        true,
        None,
        None,
        None,
    )
    .await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/", listener.local_addr().unwrap());
    let bot = Bot::new("123:test").set_api_url(endpoint.parse().unwrap());
    show(&bot, &group(), "/history", &db, 42).await.unwrap();
    show(&bot, &private(), "/history", &db, 41).await.unwrap();
    let api = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let body = loop {
            let mut chunk = [0; 4096];
            let n = socket.read(&mut chunk).await.unwrap();
            assert!(n > 0);
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|s| s == b"\r\n\r\n") {
                if let Ok(val) = serde_json::from_slice::<Value>(&buf[pos + 4..]) {
                    break val;
                }
            }
        };
        let response = json!({"ok":true,"result":{"message_id":123,"date":1700000000,
            "chat":{"id":42,"type":"private","first_name":"Test"},"text":"ok"}})
        .to_string();
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response).as_bytes()).await.unwrap();
        body
    });
    let sent = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        show(&bot, &private(), "/history youtube", &db, 42),
    )
    .await
    .unwrap();
    sent.unwrap();
    let body = api.await.unwrap();
    assert_eq!(body["chat_id"], 42);
    assert_eq!(body["protect_content"], true);
    assert_eq!(body["link_preview_options"]["is_disabled"], true);
    assert!(body["text"].as_str().unwrap().contains("Общий чат"));
}
