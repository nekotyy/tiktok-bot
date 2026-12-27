#!/usr/bin/env python3
"""Read the bot's private SQLite history locally, without a Telegram token."""
import argparse
import sqlite3
import unicodedata
from pathlib import Path


def clean(text):
    return " ".join(
        "".join(" " if unicodedata.category(c) in {"Cc", "Cf"} else c
                for c in str(text or "")).split()
    )


def main():
    parser = argparse.ArgumentParser(description="История загрузок, время по Москве")
    parser.add_argument("--db", type=Path, default=Path("data/bot.db"))
    parser.add_argument("--limit", type=int, default=10)
    parser.add_argument("--youtube", action="store_true")
    parser.add_argument("--user", help="Telegram ID или @username")
    parser.add_argument("--chat", type=int, help="ID чата")
    parser.add_argument("--errors", action="store_true")
    args = parser.parse_args()
    if not 1 <= args.limit <= 1000:
        parser.error("--limit должен быть от 1 до 1000")
    clauses, values = ["1"], []
    if args.youtube:
        clauses.append("""(video_url LIKE 'https://www.youtube.com/%'
                       OR video_url LIKE 'https://youtu.be/%' OR video_url LIKE 'https://youtube.com/%'
                       OR video_url LIKE 'https://m.youtube.com/%' OR video_url LIKE 'https://music.youtube.com/%')""")
    if args.user:
        if args.user.lstrip("-").isdecimal():
            clauses.append("actor_id = ?")
            values.append(int(args.user))
        else:
            clauses.append("username = ? COLLATE NOCASE")
            values.append(args.user.lstrip("@"))
    if args.chat is not None:
        clauses.append("chat_id = ?")
        values.append(args.chat)
    if args.errors:
        clauses.append("success = 0")
    sql = "SELECT * FROM download_history WHERE " + " AND ".join(clauses) + " ORDER BY id DESC LIMIT ?"
    db = sqlite3.connect(args.db.resolve().as_uri() + "?mode=ro", uri=True, timeout=3)
    db.row_factory = sqlite3.Row
    db.execute("PRAGMA query_only=ON")
    rows = db.execute(sql, [*values, args.limit]).fetchall()
    db.close()
    if not rows:
        print("Записей нет.")
    for row in rows:
        name = "@" + clean(row["username"]) if row["username"] else clean(row["display_name"]) or "Без имени"
        if row["sender_chat_id"] is not None:
            name = "От имени чата " + name
        kind = row["chat_kind"]
        if kind == "legacy":
            chat = "Чат не записывался"
        elif kind == "private":
            chat = "Личные сообщения"
        elif kind.startswith("inline:"):
            chat = f"Inline ({kind[7:]}) · чат неизвестен"
        else:
            chat = f"{clean(row['chat_title']) or 'Группа'} ({row['chat_id']})"
        result = "Успешно" if row["success"] else "Ошибка"
        if row["cached"]:
            result += " · кэш"
        print(f"#{row['id']}  {row['msk']} МСК  {result}")
        print(f"{name} ({row['actor_id']}) → {chat}")
        if row["media_title"]:
            print(clean(row["media_title"])[:180])
        print(clean(row["video_url"]))
        if row["error_message"]:
            print(clean(row["error_message"])[:200])
        print()


if __name__ == "__main__":
    main()
