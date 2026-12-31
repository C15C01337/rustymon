mod app;
mod backend;
mod history;
#[cfg(windows)]
mod native_console;
mod render;

use std::{
    io::{self, IsTerminal},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use crossterm::{
    cursor::Show,
    event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind, MouseEventKind},
    execute,
};

use crate::{
    capture::{Recorder, SeekPosition, Source},
    cli::Args,
    model::{Frame, Key, clean},
    platform::{self, Details},
    scanner::Request,
    view::View,
};

use app::App;

enum Message {
    Input(io::Result<Event>),
    Sample(io::Result<Option<Arc<Frame>>>),
    Inspect(Key, io::Result<Details>),
    Stop,
}

// Wake the input thread on all exits, including unwinding a rendering error.
struct StopInput<'a>(&'a AtomicBool);
impl Drop for StopInput<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

struct Restore {
    mouse: bool,
    alternate: bool,
}

impl Drop for Restore {
    fn drop(&mut self) {
        if self.mouse {
            let _ = execute!(io::stdout(), DisableMouseCapture);
        }
        #[cfg(unix)]
        let _ = execute!(io::stdout(), event::DisableBracketedPaste);
        if self.alternate {
            let _ = execute!(io::stdout(), Show);
            let _ = ratatui::try_restore();
        } else {
            let _ = disable_raw_mode();
        }
    }
}

pub fn run(
    args: Args,
    mut source: Source,
    mut recorder: Option<Recorder>,
    view: View,
    position: Option<SeekPosition>,
) -> io::Result<()> {
    let first = source
        .next(&args.request())?
        .ok_or_else(|| io::Error::other("no data"))?;
    if let Some(writer) = &mut recorder {
        writer.append(&first)?;
    }
    let mut app = App::new(&args, view, first);
    for _ in 0..position.map_or(0, |p| p.prior) {
        let previous = source.next(&args.request())?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "recording changed during seek",
            )
        })?;
        app.store(previous);
    }
    app.start(&args, position);
    let stopping = Arc::new(AtomicBool::new(false));
    #[cfg(target_os = "linux")]
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
        signal_hook::flag::register(signal, Arc::clone(&stopping))?;
    }
    #[cfg(windows)]
    let _modes = native_console::Modes::save();
    let mut guard = Restore {
        mouse: false,
        alternate: false,
    };
    enable_raw_mode()?;
    let mut terminal = backend::terminal(&mut guard.alternate)?;
    if !args.no_mouse {
        guard.mouse = true;
        execute!(io::stdout(), EnableMouseCapture)?;
    }
    #[cfg(unix)]
    execute!(io::stdout(), event::EnableBracketedPaste)?;

    // Only the main thread renders. Bounded queues plus at most one outstanding
    // request of each type keep slow terminals and slow OS calls from building a backlog.
    thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel(32);
        let (scan, scans) = mpsc::sync_channel(1);
        let (inspect, inspections) = mpsc::sync_channel(1);
        let input_tx = tx.clone();
        let stop = Arc::clone(&stopping);
        scope.spawn(move || input_loop(input_tx, stop));
        let inspect_tx = tx.clone();
        scope.spawn(move || {
            while let Ok(key) = inspections.recv() {
                if inspect_tx
                    .send(Message::Inspect(key, platform::details(key)))
                    .is_err()
                {
                    break;
                }
            }
        });
        scope.spawn(move || {
            while let Ok(request) = scans.recv() {
                let sample = source.next(&request).and_then(|sample| {
                    if let (Some(writer), Some(frame)) = (&mut recorder, &sample) {
                        writer.append(frame)?;
                    }
                    Ok(sample)
                });
                if tx.send(Message::Sample(sample)).is_err() {
                    break;
                }
            }
        });
        let _stop = StopInput(&stopping);
        event_loop(&mut terminal, &mut app, rx, scan, inspect)
    })
}

fn input_loop(tx: SyncSender<Message>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Relaxed) {
        let input = match event::poll(Duration::from_millis(100)) {
            // A closed PTY can signal EOF without sending SIGHUP, for example
            // when we do not own the controlling terminal.
            Ok(false) if io::stdin().is_terminal() && io::stdout().is_terminal() => continue,
            Ok(false) => break,
            Ok(true) => event::read(),
            Err(_) if !io::stdin().is_terminal() => break,
            Err(error) => Err(error),
        };
        match &input {
            Ok(Event::Mouse(m))
                if matches!(
                    m.kind,
                    MouseEventKind::Moved | MouseEventKind::Up(_) | MouseEventKind::Drag(_)
                ) =>
            {
                continue;
            }
            Ok(Event::Key(k)) if k.kind == KeyEventKind::Release => continue,
            _ => {}
        }
        let failed = input.is_err();
        if tx.send(Message::Input(input)).is_err() || failed {
            return;
        }
    }
    let _ = tx.send(Message::Stop);
}

fn event_loop(
    terminal: &mut backend::Dashboard,
    app: &mut App,
    messages: Receiver<Message>,
    scan: SyncSender<Request>,
    inspect: SyncSender<Key>,
) -> io::Result<()> {
    let mut next = Instant::now() + Duration::from_millis(app.interval_ms);
    let mut scanning = false;
    let mut inspecting = false;
    let mut refresh_details = Instant::now();
    let mut hit = render::HitMap::default();
    let mut dirty = true;
    while !app.quit {
        if dirty {
            if let Err(err) = terminal.draw(|frame| hit = render::draw(frame, app)) {
                if !io::stdout().is_terminal() {
                    break;
                }
                return Err(err);
            }
            dirty = false;
        }
        if !inspecting
            && let Some(key) = app.details_key()
            && (app.details.as_ref().is_none_or(|(k, _)| *k != key)
                || Instant::now() >= refresh_details)
        {
            inspect
                .send(key)
                .map_err(|_| io::Error::other("inspector unavailable"))?;
            inspecting = true;
        }
        let can_play = !app.paused && (!app.eof || !app.at_latest());
        if !scanning && (app.step || (can_play && Instant::now() >= next)) {
            next = Instant::now() + Duration::from_millis(app.interval_ms);
            if app.replay && !app.at_latest() {
                app.move_to(app.position + 1);
                app.rebuild();
                dirty = true;
                continue;
            }
            scan.send(Request {
                threads: app.thread_pid(),
                watch: app.watch.clone(),
                warmup: false,
            })
            .map_err(|_| io::Error::other("collector unavailable"))?;
            scanning = true;
        }
        let timeout = if scanning || !can_play {
            Duration::from_secs(60)
        } else {
            next.saturating_duration_since(Instant::now())
        };
        let message = match messages.recv_timeout(timeout) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("UI workers stopped"));
            }
        };
        let interval = app.interval_ms;
        let paused = app.paused;
        match message {
            Message::Input(input) => match input? {
                Event::Key(key) => app.key(key),
                Event::Mouse(mouse) => hit.click(app, mouse),
                Event::Paste(text) => app.paste(&text),
                Event::Resize(_, _) => {}
                _ => continue,
            },
            Message::Sample(result) => {
                scanning = false;
                if let Some(frame) = result? {
                    app.push(frame);
                } else {
                    app.eof = true;
                    app.paused = true;
                    app.step = false;
                }
            }
            Message::Inspect(key, result) => {
                inspecting = false;
                if app.details_key() == Some(key) {
                    app.details = Some((key, result.map_err(|e| clean(&e.to_string()).into())));
                    // File counts, owner and command can change within one process lifetime.
                    // Refresh on a subsequent UI wakeup, without an additional timer thread.
                    refresh_details = Instant::now() + Duration::from_secs(5);
                }
            }
            Message::Stop => break,
        }
        if interval != app.interval_ms || (paused && !app.paused) {
            next = Instant::now()
                + Duration::from_millis(if paused && !app.replay {
                    0
                } else {
                    app.interval_ms
                });
        }
        dirty = true;
    }
    Ok(())
}
