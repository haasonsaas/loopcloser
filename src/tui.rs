use crate::errors::AppResult;
use crate::loops::{build_loops, LoopsOptions};
use crate::policy::Policy;
use crossterm::event::{self, Event, KeyCode};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph};
use ratatui::Terminal;
use std::io::{self};
use std::time::{Duration, Instant};

pub struct TuiOptions {
    pub include_gh: bool,
    pub include_things: bool,
    pub waiting_days: i64,
    pub include_calendar: bool,
    pub calendar_lookback_days: i64,
}

pub fn run_tui(policy: &Policy, opts: TuiOptions) -> AppResult<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut last_refresh = Instant::now();
    let (mut report, _, _) = build_loops(
        policy,
        LoopsOptions {
            include_gh: opts.include_gh,
            include_things: opts.include_things,
            waiting_days: opts.waiting_days,
            include_calendar: opts.include_calendar,
            calendar_lookback_days: opts.calendar_lookback_days,
        },
    )?;

    loop {
        terminal.draw(|frame| {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(3)].as_ref())
                .split(frame.size());

            let header = Paragraph::new(Line::from(format!(
                "LoopCloser • {} items • refresh: r • quit: q",
                report.items.len()
            )))
            .block(Block::default().borders(Borders::ALL).title("Status"));
            frame.render_widget(header, chunks[0]);

            let items = report
                .items
                .iter()
                .map(|item| {
                    ListItem::new(format!(
                        "[{}] {}{}",
                        item.source,
                        item.title,
                        item.url
                            .as_ref()
                            .map(|url| format!(" ({})", url))
                            .unwrap_or_default()
                    ))
                })
                .collect::<Vec<_>>();

            let list = List::new(items)
                .block(Block::default().borders(Borders::ALL).title("Loops"))
                .highlight_style(Style::default().fg(Color::Yellow));
            frame.render_widget(list, chunks[1]);
        })?;

        if event::poll(Duration::from_millis(200))? {
            if let Event::Key(key) = event::read()? {
                match key.code {
                    KeyCode::Char('q') => break,
                    KeyCode::Char('r') => {
                        let (fresh, _, _) = build_loops(
                            policy,
                            LoopsOptions {
                                include_gh: opts.include_gh,
                                include_things: opts.include_things,
                                waiting_days: opts.waiting_days,
                                include_calendar: opts.include_calendar,
                                calendar_lookback_days: opts.calendar_lookback_days,
                            },
                        )?;
                        report = fresh;
                        last_refresh = Instant::now();
                    }
                    _ => {}
                }
            }
        }

        if last_refresh.elapsed().as_secs() > 300 {
            let (fresh, _, _) = build_loops(
                policy,
                LoopsOptions {
                    include_gh: opts.include_gh,
                    include_things: opts.include_things,
                    waiting_days: opts.waiting_days,
                    include_calendar: opts.include_calendar,
                    calendar_lookback_days: opts.calendar_lookback_days,
                },
            )?;
            report = fresh;
            last_refresh = Instant::now();
        }
    }

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    Ok(())
}
