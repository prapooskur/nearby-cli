use anyhow::{Context, Result, ensure};
use clap::Parser;
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use nby::{
    discovery::{Device, Discovery, DiscoveryEvent, display_text},
    transfer::{self, TransferEvent},
};
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Gauge, List, ListItem, ListState, Paragraph, Wrap},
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
    about = "Share files to Android Quick Share over the same Wi-Fi network"
)]
struct Args {
    /// Files to queue (directories are not supported)
    files: Vec<PathBuf>,
    /// Name shown on the phone
    #[arg(long, default_value = "nby laptop")]
    name: String,
    /// Connect to a known receiver, bypassing multicast discovery
    #[arg(long)]
    connect: Option<SocketAddr>,
    /// Print discovered receivers for this many seconds without opening the TUI
    #[arg(long, value_name = "SECONDS")]
    discover: Option<u64>,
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
    input: Option<String>,
}
impl App {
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
                if let Some(existing) = self.devices.iter_mut().find(|d| d.id == device.id) {
                    *existing = device;
                } else {
                    self.devices.push(device);
                }
            }
            DiscoveryEvent::Removed(id) => {
                self.devices.retain(|d| d.id != id);
                self.selected = self.selected.min(self.devices.len().saturating_sub(1));
            }
            DiscoveryEvent::Error(error) => self.note(error),
        }
    }
    fn transfer(&mut self, event: TransferEvent) {
        match event {
            TransferEvent::Status(text) => self.note(text),
            TransferEvent::Verify { pin, reply } => {
                self.pin = Some(pin);
                self.confirmation = Some(reply);
            }
            TransferEvent::Progress { sent, total } => self.progress = (sent, total),
            TransferEvent::Sent => {
                self.active = false;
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
}
fn draw(frame: &mut ratatui::Frame, app: &App) {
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
            Span::raw("  Nearby Share · Wi-Fi LAN"),
        ]))
        .block(Block::bordered()),
        rows[0],
    );
    let cols =
        Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).split(rows[1]);
    if app.devices.is_empty() {
        frame.render_widget(Paragraph::new("Looking for phones…\n\nOn Android, open Files by Google → Quick Share → Receive. Keep both devices on the same Wi-Fi.\n\nSee README for Samsung and QR receive mode.").wrap(Wrap {trim:false}).block(Block::bordered().title(" Receivers ")),cols[0]);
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
    let files: Vec<_> = app
        .paths
        .iter()
        .map(|p| ListItem::new(display_text(&p.display().to_string())))
        .collect();
    frame.render_widget(
        List::new(files).block(Block::bordered().title(format!(
            " Files ({}) · a add · d remove last ",
            app.paths.len()
        ))),
        cols[1],
    );
    let text = if let Some(input) = &app.input {
        format!("File path: {input}\nEnter to add · Esc to cancel")
    } else if let Some(pin) = &app.pin {
        format!(
            "PIN  {pin}   {}\n{}",
            if app.confirmation.is_some() {
                "Does this match the phone? y confirm · n reject"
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
        Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)]).split(rows[4]);
    let (sent, total) = app.progress;
    let ratio = if total == 0 {
        0.0
    } else {
        (sent as f64 / total as f64).clamp(0.0, 1.0)
    };
    frame.render_widget(
        Gauge::default()
            .block(Block::bordered())
            .gauge_style(Style::default().fg(Color::Cyan))
            .ratio(ratio)
            .label(format!("{} / {}", size(sent), size(total))),
        bottom[0],
    );
    frame.render_widget(
        Paragraph::new("↑↓ receiver · Enter send · c cancel · q quit").block(Block::bordered()),
        bottom[1],
    );
}
fn size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else {
        format!("{:.1} MiB", bytes as f64 / 1048576.)
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    nby::discovery::endpoint_info(&args.name)?;
    let (discovery_tx, mut discovery_rx) = mpsc::channel(64);
    let discovery = Discovery::start(discovery_tx);
    if let Some(seconds) = args.discover {
        let _discovery = discovery?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => break,
                event = discovery_rx.recv() => if let Some(DiscoveryEvent::Found(d))=event { println!("{}\t{:?}",d.name,d.addresses); },
            }
        }
        return Ok(());
    }
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "TUI requires a terminal; use --discover SECONDS for discovery diagnostics"
    );
    let mut app = App {
        devices: vec![],
        selected: 0,
        paths: args.files,
        status: "Choose a receiver, then press Enter to send".into(),
        log: vec![],
        pin: None,
        confirmation: None,
        progress: (0, 0),
        active: false,
        input: None,
    };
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
    let mut cancel = CancellationToken::new();
    let mut task: Option<tokio::task::JoinHandle<()>> = None;
    let result: Result<()> = async {
        loop {
            while let Ok(event) = discovery_rx.try_recv() {
                app.discover(event);
            }
            while let Ok(event) = receiver.try_recv() {
                app.transfer(event);
            }
            terminal.draw(|f| draw(f, &app))?;
            if event::poll(Duration::from_millis(30))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind != KeyEventKind::Press {
                        continue;
                    }
                    if key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        break;
                    }
                    if let Some(input) = app.input.as_mut() {
                        match key.code {
                            KeyCode::Esc => app.input = None,
                            KeyCode::Enter => {
                                let path = PathBuf::from(input.as_str());
                                if path.is_file() {
                                    app.paths.push(path);
                                    app.input = None;
                                } else {
                                    app.note("Path must name a readable regular file".into());
                                }
                            }
                            KeyCode::Backspace => {
                                input.pop();
                            }
                            KeyCode::Char(c) if !c.is_control() => {
                                if input.len() < 4096 {
                                    input.push(c);
                                }
                            }
                            _ => {}
                        }
                        continue;
                    }
                    match key.code {
                        KeyCode::Char('q') => break,
                        KeyCode::Char('a') if !app.active => app.input = Some(String::new()),
                        KeyCode::Char('d') if !app.active => {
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
                                app.note("PIN confirmed; waiting for phone acceptance".into());
                            }
                        }
                        KeyCode::Char('n') => {
                            if let Some(reply) = app.confirmation.take() {
                                let _ = reply.send(false);
                            }
                        }
                        KeyCode::Char('c') | KeyCode::Esc => cancel.cancel(),
                        KeyCode::Enter if !app.active => {
                            if let Some(device) = app.devices.get(app.selected).cloned() {
                                if app.paths.is_empty() {
                                    app.note("Add a file with a before sending".into());
                                    continue;
                                }
                                cancel = CancellationToken::new();
                                app.active = true;
                                app.pin = None;
                                app.progress = (0, 0);
                                task = Some(tokio::spawn(transfer::send(
                                    device,
                                    app.paths.clone(),
                                    args.name.clone(),
                                    events.clone(),
                                    cancel.clone(),
                                )));
                            }
                        }
                        _ => {}
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    }
    .await;
    cancel.cancel();
    // Drop queued UI sends before joining a cancelled task.
    drop(receiver);
    if let Some(task) = task {
        task.await.context("transfer task failed")?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn renders_small_terminal_and_pin_prompt() {
        let app = App {
            devices: vec![],
            selected: 0,
            paths: vec![],
            status: "Waiting".into(),
            log: vec![],
            pin: Some("0123".into()),
            confirmation: None,
            progress: (0, 0),
            active: false,
            input: None,
        };
        for (w, h) in [(30, 10), (100, 30)] {
            let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
            terminal.draw(|f| draw(f, &app)).unwrap();
        }
    }
}
