use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap},
    Frame,
};

use super::{Action, App, Custom, Panel, Screen, CPU_MENU, MENU};

const ACCENT: Color = Color::Cyan;
const MUTED: Color = Color::Gray;

pub(super) fn draw(frame: &mut Frame<'_>, app: &App) {
    let area = frame.area();
    if area.width < 24 || area.height < 7 {
        frame.render_widget(
            Paragraph::new("Resize terminal · Q quit").wrap(Wrap { trim: true }),
            area,
        );
        return;
    }
    frame.render_widget(
        Block::default().style(
            Style::default()
                .bg(Color::Rgb(11, 24, 31))
                .fg(Color::Rgb(221, 239, 242)),
        ),
        area,
    );

    let [header, body, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(3),
        Constraint::Length(2),
    ])
    .areas(area);

    let section = match app.screen {
        Screen::Menu => "Benchmarks",
        Screen::Cpu => "CPU Benchmarks",
        Screen::Custom => "Custom Benchmark",
        Screen::History => "Result History",
        Screen::Report => app.report.title.as_str(),
        Screen::Monitor => "Hardware Monitor",
        Screen::Form => "Files and Settings",
    };
    let subtitle = if app.screen == Screen::Report {
        format!("{}   {}", app.status.replace('\n', " · "), app.timing())
    } else if app.screen == Screen::History && app.history_notice.is_some() {
        app.history_notice.clone().unwrap_or_default()
    } else {
        format!("{} logical workers available", app.thread_limit)
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(vec![
                Span::styled(
                    " RustBench ",
                    Style::default()
                        .fg(Color::Black)
                        .bg(ACCENT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!("  {section}")),
            ]),
            Line::styled(subtitle, Style::default().fg(MUTED)),
        ]),
        header,
    );

    let split_width = if matches!(app.screen, Screen::Report | Screen::History) {
        136
    } else {
        78
    };
    if app.screen == Screen::Form {
        draw_form(frame, app, body);
    } else if area.width >= split_width {
        let [left, right] =
            Layout::horizontal([Constraint::Length(38), Constraint::Min(1)]).areas(body);
        draw_left(frame, app, left);
        draw_right(frame, app, right);
    } else {
        match app.panel {
            Panel::Left => draw_left(frame, app, body),
            Panel::Right => draw_right(frame, app, body),
        }
    }

    let commands = match (app.screen, app.panel) {
        (Screen::Report, _) if app.job.is_some() => {
            "↑↓←→ Scroll   Tab Panel   Ctrl+C Cancel   Esc Back   Q Quit"
        }
        (Screen::Report, _) if app.welcome => "Enter Continue   ↑↓ Scroll   Q Quit",
        (Screen::Report, _) if app.report.measured.is_some() => {
            "↑↓←→ Scroll   D Details/Summary   E Export   Tab Panel   Esc Back   Q Quit"
        }
        (Screen::Report | Screen::Monitor, _) => {
            "↑↓←→ Scroll results   Tab Panel   Esc Back   Q Quit"
        }
        (Screen::Form, _)
            if app
                .form
                .as_ref()
                .is_some_and(|form| matches!(form.action, Action::StorageBenchmark { .. })) =>
        {
            "↑↓ Drives   Tab I/O mode   Enter Start   Esc Back"
        }
        (Screen::Form, _) => "Type a path   Enter Confirm   Esc Back",
        (Screen::History, _) if app.export_mode => {
            "↑↓ Select   Enter Export   Tab Panel   Esc Back   Q Quit"
        }
        (Screen::History, Panel::Right) => {
            "↑↓←→ Scroll   Enter Open   I Import   Tab Panel   Esc Back   Q Quit"
        }
        (Screen::History, _) => "↑↓ Select   Enter Open   I Import   Tab Panel   Esc Back   Q Quit",
        (Screen::Custom, Panel::Left) => {
            "↑↓ Select   ←→ Change   Enter Apply   Tab Panel   Esc Back   Q Quit"
        }
        _ => "↑↓ Navigate   Enter Select   Tab Panel   Esc Back   Q Quit",
    };
    frame.render_widget(
        Paragraph::new(commands)
            .style(Style::default().fg(MUTED))
            .wrap(Wrap { trim: true }),
        footer,
    );
}

fn draw_left(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let active = app.panel == Panel::Left;
    match app.screen {
        Screen::Menu | Screen::Cpu => {
            let (menu, index): (&[_], _) = if app.screen == Screen::Cpu { (&CPU_MENU, app.cpu_menu) } else { (&MENU, app.menu) };
            let items = menu.iter().map(|(title, _)| ListItem::new(*title));
            list(
                frame,
                area,
                panel("Benchmarks", active),
                items,
                Some(index),
            );
        }
        Screen::Custom => {
            let mut rows: Vec<_> = Custom::GROUPS
                .into_iter()
                .zip(app.custom.enabled)
                .map(|(group, enabled)| {
                    let mark = if enabled { "x" } else { " " };
                    ListItem::new(format!("[{mark}] {}", group.label()))
                })
                .collect();
            let options = app.custom.options;
            rows.extend([
                ListItem::new(format!(
                    "Duration       {} ms",
                    options.duration.as_millis()
                )),
                ListItem::new(format!("Samples        {}", options.samples)),
                ListItem::new(format!("Worker limit   {}", options.threads)),
                ListItem::new("Save profile…"),
                ListItem::new("Load profile…"),
                ListItem::new("Start benchmark"),
            ]);
            list(
                frame,
                area,
                panel("Configuration", active),
                rows,
                Some(app.custom.selection),
            );
        }
        Screen::History if !app.history.is_empty() => {
            let items = app.history.iter().enumerate().map(|(index, record)| {
                let settings = record
                    .lines
                    .first()
                    .and_then(|line| line.split('|').next())
                    .unwrap_or_default()
                    .trim();
                ListItem::new(vec![
                    Line::raw(format!("{}. {}", index + 1, record.title)),
                    Line::styled(settings, Style::default().fg(MUTED)),
                ])
            });
            list(
                frame,
                area,
                panel(if app.export_mode { "Choose a run to export" } else { "Completed runs" }, active),
                items,
                Some(app.history_selection),
            );
        }
        Screen::History => {
            let message = app
                .history_notice
                .as_deref()
                .unwrap_or("Completed benchmarks will appear here.");
            details(frame, area, panel("Completed runs", active), message);
        }
        Screen::Report => {
            let hint = if app.job.is_some() {
                "Ctrl+C cancels the current sample. Completed rows will stay visible."
            } else {
                "Tab focuses the results. Escape returns to the previous screen."
            };
            let sensors = if app.job.is_some() { app.monitor.lines.join("\n") } else { String::new() };
            details(
                frame,
                area,
                panel("Run status", active),
                format!("{}\n{}\n\n{hint}\n\n{sensors}", app.status, app.timing()),
            );
        }
        Screen::Monitor => details(frame, area, panel("Sampling", active), "Measurements refresh about once per second. CPU frequency is reported by Windows. Unavailable sensors are shown as N/A."),
        Screen::Form => {}
    }
}

fn draw_right(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let active = app.panel == Panel::Right;
    match app.screen {
        Screen::Menu | Screen::Cpu => {
            let (title, description) = if app.screen == Screen::Cpu {
                CPU_MENU[app.cpu_menu]
            } else {
                MENU[app.menu]
            };
            details(
                frame,
                area,
                panel(title, active),
                format!("{description}\n\nEnter to select."),
            );
        }
        Screen::Custom => {
            let selected = Custom::GROUPS
                .into_iter()
                .zip(app.custom.enabled)
                .filter_map(|(group, enabled)| enabled.then_some(group.label()))
                .collect::<Vec<_>>();
            let text = if selected.is_empty() {
                "Enable at least one workload group.".into()
            } else {
                format!("Selected workloads\n{}\n\nUse the configuration panel to change the groups and settings.", selected.join("\n"))
            };
            details(frame, area, panel("Run preview", active), text);
        }
        Screen::Report | Screen::History | Screen::Monitor => {
            let title = match app.screen {
                Screen::History => "Saved result preview",
                Screen::Monitor => "Live sensors",
                Screen::Report if !app.details => "Summary",
                _ => "Results",
            };
            let lines = app.visible_lines();
            if lines.is_empty() {
                let message = app
                    .history_notice
                    .as_deref()
                    .unwrap_or("No results to display.");
                details(frame, area, panel(title, active), message);
                return;
            }
            let text = lines
                .iter()
                .map(|line| Line::raw(line.as_str()))
                .collect::<Vec<_>>();
            let result = Paragraph::new(text)
                .block(panel(title, active))
                .scroll(app.scroll);
            let result = if !app.details || app.welcome {
                result.wrap(Wrap { trim: true })
            } else {
                result
            };
            frame.render_widget(result, area);
        }
        Screen::Form => {}
    }
}

fn draw_form(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let Some(form) = &app.form else { return };
    let title = match &form.action {
        Action::CompareFirst => "Computer A · input JSON",
        Action::CompareSecond(_) => "Computer B · input JSON",
        Action::Import => "Import · input JSON",
        Action::Export(_) => "Export · output .json, .csv or .html",
        Action::Storage => "Storage directory",
        Action::Gpu => "GPU adapter index",
        Action::StorageBenchmark { .. } => "Benchmark target directory",
        Action::SaveProfile => "Save benchmark profile · output file",
        Action::LoadProfile => "Load benchmark profile · input file",
    };
    let mode = match &form.action {
        Action::StorageBenchmark { direct, .. } => {
            if *direct {
                "\nI/O mode: direct + write-through"
            } else {
                "\nI/O mode: cached"
            }
        }
        _ => "",
    };
    let default = form
        .default_directory
        .as_ref()
        .map_or_else(String::new, |path| format!("\nDefault: {}", path.display()));
    let drives = if form.default_directory.is_some() {
        let entries = form
            .drives
            .iter()
            .filter_map(|path| path.components().next())
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("  ");
        format!(
            "\nAvailable drives: {}",
            if entries.is_empty() {
                "none detected"
            } else {
                &entries
            }
        )
    } else {
        String::new()
    };
    let prompt = if form.default_directory.is_some() {
        "Directory >"
    } else {
        ">"
    };
    let text = format!(
        "{prompt} {}{default}{drives}\n\n{}{mode}",
        form.text, form.message
    );
    details(frame, area, panel(title, true), text);
}

fn panel(title: &str, active: bool) -> Block<'_> {
    let color = if active { ACCENT } else { MUTED };
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(color))
        .title(format!(" {title} "))
}

fn details<'a>(
    frame: &mut Frame<'_>,
    area: Rect,
    block: Block<'a>,
    text: impl Into<ratatui::text::Text<'a>>,
) {
    frame.render_widget(
        Paragraph::new(text).block(block).wrap(Wrap { trim: true }),
        area,
    );
}

fn list<'a>(
    frame: &mut Frame<'_>,
    area: Rect,
    block: Block<'a>,
    items: impl IntoIterator<Item = ListItem<'a>>,
    selection: Option<usize>,
) {
    let list = List::new(items)
        .block(block)
        .highlight_symbol("› ")
        .highlight_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD));
    let mut state = ListState::default().with_selected(selection);
    frame.render_stateful_widget(list, area, &mut state);
}
