//! Runs one logging session in the background.
//!
//! A reader thread owns the port; a separate writer thread owns the database, so a
//! slow disk never holds up reading and overflows the driver's buffer.

use std::{
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use chrono::Utc;

use crate::db::{LoggedMessage, SessionLog};

const READ_TIMEOUT: Duration = Duration::from_millis(50);
const COMMIT_INTERVAL: Duration = Duration::from_millis(250);
/// Longer lines are split, so a device that never sends a newline can't exhaust memory.
const MAX_LINE_BYTES: usize = 4096;

pub enum Event {
    Started {
        session_id: i64,
        at: Instant,
    },
    Message {
        seconds: f64,
        content: String,
    },
    /// Always the last event. Everything received is committed by this point,
    /// unless an error says otherwise.
    Ended {
        error: Option<String>,
    },
}

#[derive(Clone)]
pub struct Config {
    pub port: String,
    pub baud_rate: u32,
    pub database: PathBuf,
    /// Generate sample data instead of opening `port`.
    pub demo: bool,
}

pub struct Session {
    pub events: Receiver<Event>,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Session {
    pub fn spawn(config: Config) -> Self {
        let (events_tx, events) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread = thread::spawn(move || {
            let result = open_source(&config)
                .and_then(|source| run(source, &config, &events_tx, &thread_stop));
            let _ = events_tx.send(Event::Ended {
                error: result.err(),
            });
        });
        Self {
            events,
            stop,
            thread,
        }
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn is_stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Stops and waits until everything is saved.
    pub fn stop_and_wait(self) {
        self.request_stop();
        let _ = self.thread.join();
    }
}

fn open_source(config: &Config) -> Result<Box<dyn Read>, String> {
    if config.demo {
        return Ok(Box::new(DemoSource { tick: 0 }));
    }
    let port = serialport::new(&config.port, config.baud_rate)
        .timeout(READ_TIMEOUT)
        // Boards with native USB (Leonardo, Pico, ...) only send once DTR is set.
        .dtr_on_open(true)
        .open()
        .map_err(|e| format!("Could not open {}: {e}", config.port))?;
    Ok(Box::new(port))
}

fn run(
    mut source: Box<dyn Read>,
    config: &Config,
    events: &Sender<Event>,
    stop: &Arc<AtomicBool>,
) -> Result<(), String> {
    // Opening can be slow (Bluetooth ports); the user may have cancelled meanwhile.
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    let log = SessionLog::start(&config.database, &config.port, config.baud_rate)
        .map_err(|e| database_error(&config.database, &e))?;
    let started = Instant::now();
    let _ = events.send(Event::Started {
        session_id: log.session_id(),
        at: started,
    });

    let (log_tx, log_rx) = mpsc::channel();
    let writer_stop = stop.clone();
    let writer = thread::spawn(move || {
        let result = write_messages(log, &log_rx);
        // If writing failed, end the session rather than carry on unlogged.
        writer_stop.store(true, Ordering::Relaxed);
        result
    });

    let emit = |line: Vec<u8>| {
        let content = String::from_utf8_lossy(&line).trim().to_owned();
        if content.is_empty() {
            return;
        }
        let _ = log_tx.send(LoggedMessage {
            received_at: Utc::now(),
            content: content.clone(),
        });
        let _ = events.send(Event::Message {
            seconds: started.elapsed().as_secs_f64(),
            content,
        });
    };

    let mut lines = LineSplitter::default();
    let mut buffer = [0; 4096];
    let mut read_result = Ok(());
    while !stop.load(Ordering::Relaxed) {
        match source.read(&mut buffer) {
            Ok(count) => lines.push(&buffer[..count], &emit),
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
            Err(e) => {
                read_result = Err(format!("Lost connection to {}: {e}", config.port));
                break;
            }
        }
    }
    emit(std::mem::take(&mut lines.pending));

    drop(log_tx); // Lets the writer drain the queue and finish.
    let write_result = writer
        .join()
        .map_err(|_| "The database writer crashed".to_owned())
        .and_then(|r| r.map_err(|e| database_error(&config.database, &e)));
    write_result.and(read_result)
}

fn database_error(path: &Path, error: &rusqlite::Error) -> String {
    format!("Could not write to {}: {error}", path.display())
}

/// Saves messages in batches until the sender is dropped, then closes the session.
fn write_messages(mut log: SessionLog, messages: &Receiver<LoggedMessage>) -> rusqlite::Result<()> {
    while let Ok(first) = messages.recv() {
        let mut batch = vec![first];
        let deadline = Instant::now() + COMMIT_INTERVAL;
        while Instant::now() < deadline {
            match messages.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(message) => batch.push(message),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        }
        log.append(&batch)?;
    }
    log.finish()
}

#[derive(Default)]
struct LineSplitter {
    pending: Vec<u8>,
}

impl LineSplitter {
    fn push(&mut self, bytes: &[u8], emit: &impl Fn(Vec<u8>)) {
        for &byte in bytes {
            let is_end = matches!(byte, b'\n' | b'\r');
            if !is_end {
                self.pending.push(byte);
            }
            if is_end || self.pending.len() >= MAX_LINE_BYTES {
                emit(std::mem::take(&mut self.pending));
            }
        }
    }
}

/// Stands in for a board sending three sensor values at up to 50 Hz (`--demo`).
struct DemoSource {
    tick: u32,
}

impl Read for DemoSource {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        thread::sleep(Duration::from_millis(20));
        let t = f64::from(self.tick) * 0.02;
        self.tick += 1;
        let line = format!(
            "temperature:{:.2} humidity:{:.2} light:{:.2}\r\n",
            24.0 + 3.0 * (t * 0.7).sin(),
            48.0 + 6.0 * (t * 0.3).cos(),
            35.0 + 4.0 * (t * 1.9).sin() + (t * 23.0).sin(),
        );
        buffer[..line.len()].copy_from_slice(line.as_bytes());
        Ok(line.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::io;

    /// Returns each chunk in turn (an empty one is a timeout), then fails as an
    /// unplugged device would.
    struct Script(Vec<&'static [u8]>);

    impl Read for Script {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                return Err(io::Error::new(ErrorKind::BrokenPipe, "unplugged"));
            }
            let chunk = self.0.remove(0);
            if chunk.is_empty() {
                return Err(ErrorKind::TimedOut.into());
            }
            buffer[..chunk.len()].copy_from_slice(chunk);
            Ok(chunk.len())
        }
    }

    #[test]
    fn each_run_is_a_session_with_its_own_messages() {
        let path = std::env::temp_dir().join(format!("serial-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let config = Config {
            port: "COM_TEST".into(),
            baud_rate: 9600,
            database: path.clone(),
            demo: false,
        };

        for chunks in [
            vec![&b"1,2\r\n3,"[..], b"", b"4\r\n"],
            vec![&b"hello\ntail"[..]],
        ] {
            let (tx, rx) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let result = run(Box::new(Script(chunks)), &config, &tx, &stop);
            assert!(result.unwrap_err().contains("Lost connection"));
            assert!(matches!(rx.recv().unwrap(), Event::Started { .. }));
        }

        let conn = Connection::open(&path).unwrap();
        let rows: Vec<(i64, String)> = conn
            .prepare(
                "SELECT s.id, m.content FROM sessions s JOIN messages m ON m.session_id = s.id
                 WHERE s.ended_at IS NOT NULL AND s.port = 'COM_TEST' AND s.baud_rate = 9600
                 ORDER BY m.id",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let expected = [(1, "1,2"), (1, "3,4"), (2, "hello"), (2, "tail")];
        assert_eq!(rows, expected.map(|(id, s)| (id, s.to_owned())));

        conn.pragma_update(None, "foreign_keys", true).unwrap();
        let orphan = conn.execute(
            "INSERT INTO messages (session_id, received_at, content) VALUES (99, '', '')",
            [],
        );
        assert!(orphan.is_err(), "a message must belong to a session");
        conn.execute("DELETE FROM sessions WHERE id = 1", [])
            .unwrap();
        let left: i64 = conn
            .query_row("SELECT count(*) FROM messages", [], |row| row.get(0))
            .unwrap();
        assert_eq!(left, 2, "deleting a session deletes its messages");

        drop(conn);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn failed_open_reports_an_error_and_creates_no_session() {
        let database = std::env::temp_dir().join(format!("no-port-{}.db", std::process::id()));
        let session = Session::spawn(Config {
            port: "NO_SUCH_PORT".into(),
            baud_rate: 9600,
            database: database.clone(),
            demo: false,
        });
        let Event::Ended { error: Some(error) } = session.events.recv().unwrap() else {
            panic!("expected an error");
        };
        assert!(error.contains("NO_SUCH_PORT"), "{error}");
        assert!(!database.exists());
    }

    #[test]
    fn endless_line_is_split() {
        let count = std::cell::Cell::new(0);
        let mut lines = LineSplitter::default();
        lines.push(&[b'x'; MAX_LINE_BYTES * 2 + 1], &|_| {
            count.set(count.get() + 1)
        });
        assert_eq!((count.get(), lines.pending.len()), (2, 1));
    }
}
