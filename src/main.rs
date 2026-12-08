use anyhow::{Context, Result, ensure};
use clap::Parser;
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use nby::{
    browser::Browser,
    discovery::{Device, Discovery, DiscoveryEvent, display_text},
    receive::{ReceiveConfig, Receiver},
    transfer::{self, TransferEvent},
    wakeup::Wakeup,
};
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Gauge, List, ListItem, ListState, Paragraph, Wrap},
};
use std::{
    io::{self, IsTerminal},
    net::SocketAddr,
    path::PathBuf,
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(
    version,
    about = "Send and receive files with Android Quick Share over Wi-Fi LAN"
)]
struct Args {
    /// Files to queue; use b in the TUI to browse for more
    files: Vec<PathBuf>,
    #[arg(long, default_value = "nby laptop")]
    name: String,
    /// Connect to a known receiver, bypassing multicast discovery
    #[arg(long)]
    connect: Option<SocketAddr>,
    /// Print discovered receivers without opening the TUI
    #[arg(long, value_name = "SECONDS", conflicts_with = "receive")]
    discover: Option<u64>,
    /// Disable the Bluetooth wake-up advertisement; use explicit Receive on Android
    #[arg(long)]
    no_ble: bool,
    /// Start in receive mode (r switches modes in the TUI)
    #[arg(long)]
    receive: bool,
    /// Directory for incoming files; existing files are never overwritten
    #[arg(long, default_value = "./received")]
    receive_dir: PathBuf,
    /// Address for incoming TCP connections; port 0 chooses an available port
    #[arg(long, default_value = "0.0.0.0:0")]
    listen: SocketAddr,
    /// Maximum size of one incoming offer, in MiB
    #[arg(long,default_value_t=10240,value_parser=clap::value_parser!(u64).range(1..=1048576))]
    max_receive_mib: u64,
}
struct Screen;
impl Screen {
    fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let guard = Self;
        execute!(io::stdout(), EnterAlternateScreen)?;
        Ok(guard)
    }
}
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
    }
}
struct Picker {
    browser: Browser,
    selection: Vec<bool>,
    state: ListState,
    location: Option<String>,
}
struct App {
    devices: Vec<Device>,
    selected: usize,
    paths: Vec<PathBuf>,
    status: String,
    log: Vec<String>,
    pin: Option<String>,
    confirmation: Option<oneshot::Sender<bool>>,
    progress: (u64, u64),
    active: bool,
    receiving: bool,
    complete: bool,
    incoming: Vec<(String, u64)>,
    directory: PathBuf,
    cancel: CancellationToken,
    picker: Option<Picker>,
    browser_directory: PathBuf,
}
impl App {
    fn new(paths: Vec<PathBuf>, directory: PathBuf) -> Self {
        Self {
            devices: vec![],
            selected: 0,
            paths,
            status: "b browse files · select a receiver · Enter send · r receive".into(),
            log: vec![],
            pin: None,
            confirmation: None,
            progress: (0, 0),
            active: false,
            receiving: false,
            complete: false,
            incoming: vec![],
            directory,
            cancel: CancellationToken::new(),
            picker: None,
            browser_directory: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        }
    }
    fn note(&mut self, text: String) {
        self.status = display_text(&text);
        self.log.push(self.status.clone());
        if self.log.len() > 100 {
            self.log.remove(0);
        }
    }
    fn discover(&mut self, event: DiscoveryEvent) {
        match event {
            DiscoveryEvent::Found(device) => {
                if let Some(old) = self.devices.iter_mut().find(|d| d.id == device.id) {
                    *old = device;
                } else {
                    self.devices.push(device);
                }
            }
            DiscoveryEvent::Removed(id) => {
                self.devices.retain(|d| d.id != id);
                self.selected = self.selected.min(self.devices.len().saturating_sub(1));
            }
            DiscoveryEvent::Error(error) | DiscoveryEvent::Notice(error) => self.note(error),
        }
    }
    fn transfer(&mut self, event: TransferEvent) {
        match event {
            TransferEvent::Status(text) => self.note(text),
            TransferEvent::Verify { pin, reply } => {
                self.pin = Some(pin);
                self.confirmation = Some(reply);
            }
            TransferEvent::Receiving { cancel } => {
                self.active = true;
                self.complete = false;
                self.pin = None;
                self.incoming.clear();
                self.progress = (0, 0);
                self.cancel = cancel;
                self.picker = None;
            }
            TransferEvent::Incoming {
                sender,
                pin,
                files,
                directory,
                reply,
            } => {
                self.pin = Some(pin);
                self.confirmation = Some(reply);
                self.incoming = files;
                self.directory = directory;
                self.progress = (0, self.incoming.iter().map(|(_, bytes)| bytes).sum());
                self.note(format!(
                    "{sender} wants to send {} file(s). y accept matching PIN · n decline",
                    self.incoming.len()
                ));
            }
            TransferEvent::Saved(path) => self.note(format!("Saved {}", path.display())),
            TransferEvent::Received(paths) => {
                self.active = false;
                self.complete = true;
                self.confirmation = None;
                self.note(format!(
                    "Received {} file(s) into {} — ready for the next transfer",
                    paths.len(),
                    self.directory.display()
                ));
            }
            TransferEvent::Progress { sent, total } => self.progress = (sent, total),
            TransferEvent::Sent => {
                self.active = false;
                self.complete = true;
                self.confirmation = None;
                self.note("Sent — check the files on your phone".into());
            }
            TransferEvent::Failed(error) => {
                self.active = false;
                self.confirmation = None;
                self.note(error);
            }
        }
    }
    fn open_browser(&mut self) {
        match Browser::open(&self.browser_directory) {
            Ok(browser) => {
                let selection = browser.selection_flags(&self.paths);
                self.picker = Some(Picker {
                    browser,
                    selection,
                    state: ListState::default(),
                    location: None,
                })
            }
            Err(error) => self.note(format!("{error:#}")),
        }
    }
    fn browser_key(&mut self, key: KeyCode) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        let result: Result<()> = if let Some(location) = picker.location.as_mut() {
            match key {
                KeyCode::Esc => {
                    picker.location = None;
                    Ok(())
                }
                KeyCode::Enter => {
                    let path = PathBuf::from(location.as_str());
                    let path = if path.is_absolute() {
                        path
                    } else {
                        picker.browser.directory.join(path)
                    };
                    let result = picker.browser.navigate(&path);
                    if result.is_ok() {
                        picker.location = None;
                    }
                    result
                }
                KeyCode::Backspace => {
                    location.pop();
                    Ok(())
                }
                KeyCode::Char(c) if !c.is_control() && location.len() < 4096 => {
                    location.push(c);
                    Ok(())
                }
                _ => Ok(()),
            }
        } else {
            match key {
                KeyCode::Esc | KeyCode::Char('q') => {
                    self.browser_directory = picker.browser.directory.clone();
                    self.picker = None;
                    return;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    picker.browser.move_by(-1);
                    Ok(())
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    picker.browser.move_by(1);
                    Ok(())
                }
                KeyCode::PageUp => {
                    picker.browser.move_by(-10);
                    Ok(())
                }
                KeyCode::PageDown => {
                    picker.browser.move_by(10);
                    Ok(())
                }
                KeyCode::Home => {
                    picker.browser.selected = 0;
                    Ok(())
                }
                KeyCode::End => {
                    picker.browser.selected = picker.browser.entries.len().saturating_sub(1);
                    Ok(())
                }
                KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                    picker.browser.activate(&mut self.paths)
                }
                KeyCode::Char(' ') => picker.browser.toggle_selected(&mut self.paths),
                KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') => picker.browser.parent(),
                KeyCode::Char('.') => picker.browser.toggle_hidden(),
                KeyCode::Char('g') => {
                    picker.location = Some(String::new());
                    Ok(())
                }
                _ => Ok(()),
            }
        };
        if matches!(
            key,
            KeyCode::Enter
                | KeyCode::Right
                | KeyCode::Left
                | KeyCode::Backspace
                | KeyCode::Char(' ' | '.' | 'h' | 'l')
        ) {
            picker.selection = picker.browser.selection_flags(&self.paths);
        }
        if let Err(error) = result {
            self.note(format!("{error:#}"));
        }
    }
}
fn draw(frame: &mut ratatui::Frame, app: &mut App) {
    let rows = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(6),
        Constraint::Length(5),
        Constraint::Length(5),
        Constraint::Length(3),
    ])
    .split(frame.area());
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                " nby ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(if app.receiving {
                "  RECEIVE · visible on this network · r switch to send"
            } else {
                "  SEND · Wi-Fi LAN · r switch to receive"
            }),
        ]))
        .block(Block::bordered()),
        rows[0],
    );
    let cols =
        Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).split(rows[1]);
    if app.receiving {
        frame.render_widget(Paragraph::new(format!("On Android: select files → Share → Quick Share → choose this computer.\n\nSave to: {}\n\nCompare the PIN before accepting. c cancels this transfer; r stops receiving when idle.",display_text(&app.directory.display().to_string()))).wrap(Wrap{trim:false}).block(Block::bordered().title(" Receive ")),cols[0]);
    } else if app.devices.is_empty() {
        frame.render_widget(Paragraph::new("Looking for phones…\n\nKeep Wi-Fi and Bluetooth enabled on both devices and unlock the phone. nby sends a Bluetooth wake-up while searching.\n\nIf the phone stays hidden, open Files by Google → Quick Share → Receive. Everyone visibility alone may not advertise it.\n\nPress b to browse and queue files.").wrap(Wrap{trim:false}).block(Block::bordered().title(" Receivers ")),cols[0]);
    } else {
        let items: Vec<_> = app
            .devices
            .iter()
            .map(|d| {
                ListItem::new(vec![
                    Line::from(d.name.clone()),
                    Line::styled(
                        d.addresses
                            .first()
                            .map(ToString::to_string)
                            .unwrap_or_default(),
                        Style::default().fg(Color::DarkGray),
                    ),
                ])
            })
            .collect();
        let mut state = ListState::default().with_selected(Some(app.selected));
        frame.render_stateful_widget(
            List::new(items)
                .block(Block::bordered().title(" Receivers "))
                .highlight_symbol("› ")
                .highlight_style(Style::default().fg(Color::Cyan)),
            cols[0],
            &mut state,
        );
    }
    let (files, title): (Vec<ListItem>, String) = if app.receiving {
        (
            app.incoming
                .iter()
                .map(|(name, bytes)| {
                    ListItem::new(format!("{}  {}", display_text(name), size(*bytes)))
                })
                .collect(),
            format!(" Incoming files ({}) ", app.incoming.len()),
        )
    } else {
        (
            app.paths
                .iter()
                .map(|p| ListItem::new(display_text(&p.display().to_string())))
                .collect(),
            format!(" Queue ({}) · b browse · d remove last ", app.paths.len()),
        )
    };
    frame.render_widget(
        List::new(files).block(Block::bordered().title(title)),
        cols[1],
    );
    let text = if let Some(pin) = &app.pin {
        format!(
            "PIN  {pin}   {}\n{}",
            if app.confirmation.is_some() {
                "Compare with the phone: y accept · n decline"
            } else {
                ""
            },
            app.status
        )
    } else {
        app.status.clone()
    };
    frame.render_widget(
        Paragraph::new(text)
            .wrap(Wrap { trim: false })
            .block(Block::bordered().title(" Transfer ")),
        rows[2],
    );
    let latest: Vec<Line> = app
        .log
        .iter()
        .rev()
        .take(3)
        .rev()
        .map(|s| Line::raw(s.clone()))
        .collect();
    frame.render_widget(
        Paragraph::new(latest)
            .wrap(Wrap { trim: false })
            .block(Block::bordered().title(" Activity ")),
        rows[3],
    );
    let bottom =
        Layout::horizontal([Constraint::Percentage(35), Constraint::Percentage(65)]).split(rows[4]);
    let (done, total) = app.progress;
    let ratio = if app.complete {
        1.0
    } else if total == 0 {
        0.0
    } else {
        (done as f64 / total as f64).clamp(0.0, 1.0)
    };
    frame.render_widget(
        Gauge::default()
            .block(Block::bordered())
            .gauge_style(Style::default().fg(Color::Cyan))
            .ratio(ratio)
            .label(format!("{} / {}", size(done), size(total))),
        bottom[0],
    );
    frame.render_widget(
        Paragraph::new("b browse · Enter send · s rescan · r mode · c cancel · q quit")
            .block(Block::bordered()),
        bottom[1],
    );
    if let Some(picker) = app.picker.as_mut() {
        let area = frame.area();
        frame.render_widget(Clear, area);
        let rows = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(3),
            Constraint::Length(3),
            Constraint::Length(3),
        ])
        .split(area);
        frame.render_widget(
            Paragraph::new(display_text(
                &picker.browser.directory.display().to_string(),
            ))
            .block(Block::bordered().title(format!(" File browser · {} queued ", app.paths.len()))),
            rows[0],
        );
        let items: Vec<_> = picker
            .browser
            .entries
            .iter()
            .zip(&picker.selection)
            .map(|(entry, selected)| {
                let mark = if entry.directory {
                    "DIR"
                } else if *selected {
                    "[x]"
                } else {
                    "[ ]"
                };
                let tail = if entry.directory {
                    "/".into()
                } else {
                    format!("  {}", size(entry.bytes))
                };
                ListItem::new(format!("{mark} {}{tail}", display_text(&entry.name))).style(
                    Style::default().fg(if entry.directory {
                        Color::Cyan
                    } else {
                        Color::White
                    }),
                )
            })
            .collect();
        picker.state.select(if picker.browser.entries.is_empty() {
            None
        } else {
            Some(picker.browser.selected)
        });
        if items.is_empty() {
            frame.render_widget(
                Paragraph::new(
                    "No visible files in this folder. Backspace: parent · .: hidden files",
                )
                .wrap(Wrap { trim: false })
                .block(Block::bordered()),
                rows[1],
            );
        } else {
            frame.render_stateful_widget(
                List::new(items)
                    .block(Block::bordered())
                    .highlight_symbol("› ")
                    .highlight_style(Style::default().bg(Color::DarkGray)),
                rows[1],
                &mut picker.state,
            );
        }
        let line = if let Some(path) = &picker.location {
            format!(
                "Go to folder: {}  · Enter open · Esc cancel",
                display_text(path)
            )
        } else {
            app.status.clone()
        };
        frame.render_widget(
            Paragraph::new(line)
                .wrap(Wrap { trim: false })
                .block(Block::bordered()),
            rows[2],
        );
        frame.render_widget(Paragraph::new("↑↓ move · Enter open/toggle · Space select · Backspace parent · . hidden · g folder · Esc done").wrap(Wrap{trim:false}).block(Block::bordered()),rows[3]);
    }
}
fn size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1048576 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else {
        format!("{:.1} MiB", bytes as f64 / 1048576.)
    }
}
struct ReceiveService {
    stop: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}
async fn start_receiving(
    app: &mut App,
    args: &Args,
    events: mpsc::Sender<TransferEvent>,
) -> Result<ReceiveService> {
    let mut config = ReceiveConfig::new(args.name.clone(), args.receive_dir.clone());
    config.bind = args.listen;
    config.max_bytes = args.max_receive_mib * 1048576;
    let mut receiver = Receiver::bind(config).await?;
    receiver.advertise()?;
    let address = receiver.local_addr()?;
    let stop = CancellationToken::new();
    app.receiving = true;
    app.pin = None;
    app.complete = false;
    app.incoming.clear();
    app.progress = (0, 0);
    app.directory = args.receive_dir.canonicalize()?;
    app.note(format!(
        "Listening on {address} as {} — choose this computer in Android Quick Share",
        args.name
    ));
    let task = tokio::spawn(receiver.run(events, stop.clone()));
    Ok(ReceiveService { stop, task })
}
#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    nby::discovery::endpoint_info(&args.name)?;
    let (discovery_tx, mut discovery_rx) = mpsc::channel(64);
    let discovery = Discovery::start(discovery_tx.clone());
    let mut wakeup = if !args.receive && !args.no_ble {
        Some(Wakeup::start(discovery_tx.clone()))
    } else {
        None
    };
    if let Some(seconds) = args.discover {
        let _discovery = discovery?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
        let mut found = std::collections::HashSet::new();
        loop {
            tokio::select! {
                _=tokio::time::sleep_until(deadline)=>break,
                event=discovery_rx.recv()=>match event{
                    Some(DiscoveryEvent::Found(d))=>{found.insert(d.id.clone());println!("{}\t{:?}",d.name,d.addresses);},
                    Some(DiscoveryEvent::Removed(_))=>{},
                    Some(DiscoveryEvent::Notice(message))=>eprintln!("{}", display_text(&message)),
                    Some(DiscoveryEvent::Error(e))=>anyhow::bail!("{e}"),None=>anyhow::bail!("Discovery stopped unexpectedly"),
                }
            }
        }
        if let Some(wakeup) = wakeup.take() {
            wakeup.stop().await;
        }
        eprintln!(
            "Discovery finished: {} target(s) found in {seconds}s",
            found.len()
        );
        return Ok(());
    }
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "TUI requires a terminal; use --discover SECONDS for discovery diagnostics"
    );
    let mut app = App::new(args.files.clone(), args.receive_dir.clone());
    let _discovery = match discovery {
        Ok(d) => Some(d),
        Err(e) => {
            app.note(format!(
                "Discovery unavailable: {e}. Use --connect IP:PORT."
            ));
            None
        }
    };
    if let Some(address) = args.connect {
        app.devices.push(Device {
            id: "manual".into(),
            name: "Direct receiver".into(),
            addresses: vec![address],
        });
    }
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        previous_hook(info);
    }));
    let _screen = Screen::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let (events, mut receiver) = mpsc::channel(64);
    let mut task: Option<tokio::task::JoinHandle<()>> = None;
    let mut service: Option<ReceiveService> = None;
    let result: Result<()> = async {
        if args.receive {
            service = Some(start_receiving(&mut app, &args, events.clone()).await?);
        }
        loop {
            while let Ok(event) = discovery_rx.try_recv() {
                app.discover(event);
            }
            while let Ok(event) = receiver.try_recv() {
                app.transfer(event);
            }
            terminal.draw(|f| draw(f, &mut app))?;
            if event::poll(Duration::from_millis(30))?
                && let Event::Key(key) = event::read()?
            {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    break;
                }
                if app.picker.is_some() {
                    app.browser_key(key.code);
                    continue;
                }
                match key.code {
                    KeyCode::Char('q') => break,
                    KeyCode::Char('b') | KeyCode::Char('a') if !app.active => app.open_browser(),
                    KeyCode::Char('d') if !app.active && !app.receiving => {
                        app.paths.pop();
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if !app.devices.is_empty() {
                            app.selected = (app.selected + 1) % app.devices.len();
                        }
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        app.selected = app.selected.saturating_sub(1)
                    }
                    KeyCode::Char('y') => {
                        if let Some(reply) = app.confirmation.take() {
                            let _ = reply.send(true);
                            app.note(
                                if app.receiving {
                                    "Accepted incoming transfer"
                                } else {
                                    "PIN confirmed; waiting for phone acceptance"
                                }
                                .into(),
                            );
                        }
                    }
                    KeyCode::Char('n') => {
                        if let Some(reply) = app.confirmation.take() {
                            let _ = reply.send(false);
                        }
                    }
                    KeyCode::Char('c') | KeyCode::Esc => app.cancel.cancel(),
                    KeyCode::Char('s') if !app.active && !app.receiving => {
                        if let Some(active) = wakeup.take() { active.stop().await; }
                        app.note("Searching again — unlock the phone; enable Wi-Fi, Bluetooth and Quick Share".into());
                        if !args.no_ble { wakeup = Some(Wakeup::start(discovery_tx.clone())); }
                    }
                    KeyCode::Char('r') if !app.active => {
                        if let Some(old) = service.take() {
                            old.stop.cancel();
                            old.task.await.context("receiver task failed")?;
                            while let Ok(event) = receiver.try_recv() {
                                app.transfer(event);
                            }
                            app.receiving = false;
                            app.pin = None;
                            app.note("Send mode — b browse files · Enter send".into());
                            if !args.no_ble {
                                wakeup = Some(Wakeup::start(discovery_tx.clone()));
                            }
                        } else {
                            match start_receiving(&mut app, &args, events.clone()).await {
                                Ok(s) => {
                                    service = Some(s);
                                    if let Some(active) = wakeup.take() {
                                        active.stop().await;
                                    }
                                }
                                Err(e) => app.note(format!("Could not start receiver: {e:#}")),
                            }
                        }
                    }
                    KeyCode::Enter if !app.active && !app.receiving => {
                        if let Some(device) = app.devices.get(app.selected).cloned() {
                            if app.paths.is_empty() {
                                app.open_browser();
                                continue;
                            }
                            app.cancel = CancellationToken::new();
                            app.active = true;
                            app.complete = false;
                            app.pin = None;
                            app.progress = (0, 0);
                            task = Some(tokio::spawn(transfer::send(
                                device,
                                app.paths.clone(),
                                args.name.clone(),
                                events.clone(),
                                app.cancel.clone(),
                            )));
                        } else {
                            app.note(
                                "No receiver selected — put the phone in Quick Share receive mode"
                                    .into(),
                            );
                        }
                    }
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    }
    .await;
    app.cancel.cancel();
    drop(discovery_rx);
    if let Some(active) = wakeup.take() {
        active.stop().await;
    }
    drop(receiver);
    if let Some(service) = service {
        service.stop.cancel();
        service.task.await.context("receiver task failed")?;
    }
    if let Some(task) = task {
        task.await.context("transfer task failed")?;
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn renders_send_receive_and_browser_at_small_sizes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("photo.jpg"), b"data").unwrap();
        let mut app = App::new(vec![], dir.path().into());
        app.pin = Some("0123".into());
        app.browser_directory = dir.path().into();
        for mode in 0..3 {
            app.receiving = mode == 1;
            if mode == 2 {
                app.open_browser();
            }
            for (w, h) in [(30, 10), (100, 30)] {
                let mut t = Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
                t.draw(|f| draw(f, &mut app)).unwrap();
            }
        }
    }
    #[test]
    fn browser_keyboard_queues_file_without_starting_transfer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        std::fs::write(&path, b"data").unwrap();
        let mut app = App::new(vec![], dir.path().into());
        app.browser_directory = dir.path().into();
        app.open_browser();
        app.browser_key(KeyCode::Char(' '));
        assert_eq!(app.paths, vec![path]);
        assert_eq!(app.picker.as_ref().unwrap().selection, [true]);
        assert!(!app.active);
        app.browser_key(KeyCode::Esc);
        assert!(app.picker.is_none());
        assert_eq!(app.paths.len(), 1);
    }
}
