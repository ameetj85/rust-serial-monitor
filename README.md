# Serial Monitor

A native desktop app that reads text lines from a microcontroller over a COM port,
plots the numbers live, and logs every line to SQLite.

```
cargo run --release                     # logs to serial_log.db in the current folder
cargo run --release -- D:\logs\lab.db   # logs to a file you choose
cargo run --release -- --demo demo.db   # simulated sensors, no hardware needed
```

Pick a COM port and baud rate, then click **Connect**. Each connection is a new session.

## What gets plotted

Send one line per sample. Any of these work:

| Format | Example |
|---|---|
| Values | `23.5,48.1` (also `;`, tab or space) |
| Labelled values | `temp:23.5 hum:48.1` or `temp=23.5C, hum=48%` |
| Flat JSON | `{"temp":23.5,"hum":48.1}` |
| Header, then values | `temp,hum` followed by `23.5,48.1` |

Other lines are logged and shown, but not plotted. The first line of a session is never
plotted, because the app may have connected partway through it. Up to 8 channels are
plotted; the chart keeps the latest 200,000 points per channel.

## Database

```
sessions                         messages
  id          (primary key) <--    session_id   (foreign key, cascading delete)
  started_at                       id           (primary key)
  ended_at                         received_at
  port                             content      (the raw line)
  baud_rate
```

Times are UTC. `ended_at` is empty while a session is running, or if the app was killed.
Messages are committed about every 250 ms, and other tools can read the file meanwhile.
SQLite only enforces the foreign key and cascade on connections that run
`PRAGMA foreign_keys = ON`.

```sql
SELECT s.id, s.port, s.started_at, count(m.id) AS messages
FROM sessions s LEFT JOIN messages m ON m.session_id = s.id
GROUP BY s.id;
```

## License

[MIT](LICENSE)
