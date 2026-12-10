mod history;
mod job;
pub(crate) mod monitor;
mod view;

use std::io::{self, Stdout};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::{
    cursor::{Hide, Show},
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};

use crate::{benchmarks::full::Group, cancellation, cli::CpuOptions, report::Report, system};
use history::Record;
use job::{Job, Plan, Update};

type Console = Terminal<CrosstermBackend<Stdout>>;

pub fn run(portable: bool) -> io::Result<()> {
    let _handler = cancellation::install()?;
    enable_raw_mode()?;
    let mut app = None;
    let mut restore = RestoreTerminal { active: true };
    let result = (|| {
        execute!(io::stdout(), EnterAlternateScreen, Hide)?;
        let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        app.insert(App::new(portable)).run(&mut terminal)
    })();
    let restored = restore.finish();
    // Restore the visible terminal before waiting on any remaining driver calls.
    drop(app);
    result.and(restored)
}

struct RestoreTerminal {
    active: bool,
}

impl RestoreTerminal {
    fn finish(&mut self) -> io::Result<()> {
        let screen = execute!(io::stdout(), LeaveAlternateScreen);
        let cursor = execute!(io::stdout(), Show);
        let mode = disable_raw_mode();
        let result = screen.and(cursor).and(mode);
        self.active = result.is_err();
        result
    }
}

impl Drop for RestoreTerminal {
    fn drop(&mut self) {
        if self.active {
            let _ = self.finish();
        }
    }
}

const CPU_MENU: [(&str, &str); 7] = [
    ("Quick Benchmark", "Run the legacy integer and floating-point kernels with one worker and at the available thread limit."),
    ("Full CPU Benchmark", "Run arithmetic, SIMD, branch prediction, application workloads, cache measurements and thread scaling."),
    ("Single-Core Benchmark", "Run the quick integer and floating-point kernels with one worker. The operating system controls core placement."),
    ("Multi-Core Benchmark", "Measure aggregate integer throughput from one worker up to the available thread limit."),
    ("SIMD and Instruction Benchmarks", "Compare scalar, AVX2 and AVX-512 arithmetic where supported, then measure branch prediction."),
    ("Cache and Memory Benchmarks", "Measure read bandwidth and dependent-load latency for L1, L2 and L3 working sets."),
    ("Real-World Workloads", "Measure software SHA-256, FP32 matrix multiplication and RLE compression and decompression."),
];

const MENU: [(&str, &str); 16] = [
    (
        "Quick System Benchmark",
        "Measure basic processor throughput and DRAM in a short session.",
    ),
    (
        "Full System Benchmark",
        "Run the full CPU and RAM suites. You can also select a drive for storage testing.",
    ),
    ("CPU Benchmark", "Choose a processor benchmark preset."),
    (
        "GPU Benchmark",
        "Measure compute, device memory, and host transfers on a selected GPU.",
    ),
    (
        "RAM Benchmark",
        "Measure DRAM throughput, latency and bandwidth scaling.",
    ),
    (
        "Storage Benchmark",
        "Measure file transfer speed and small-request latency on a selected drive.",
    ),
    (
        "Custom Benchmark",
        "Choose workloads, duration, samples and worker limit.",
    ),
    (
        "Hardware Monitor",
        "View CPU and memory utilization and available sensor readings.",
    ),
    (
        "System Information",
        "Inspect Windows, memory, CPU topology and caches.",
    ),
    (
        "Benchmark History",
        "Open completed runs. I imports a RustBench JSON report.",
    ),
    (
        "Compare Results",
        "Compare two compatible RustBench JSON reports side by side.",
    ),
    (
        "Export Report",
        "Choose a completed run to export as JSON, CSV, plain text or offline HTML.",
    ),
    (
        "Settings",
        "Inspect or change the current result storage directory.",
    ),
    (
        "About RustBench",
        "Read the controls, measurement units and program version.",
    ),
    (
        "Hardware Diagnostics",
        "Run bounded CPU, GPU, RAM, storage and Windows event checks.",
    ),
    ("Exit", "Close RustBench and restore the terminal."),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Menu,
    Cpu,
    Custom,
    History,
    Report,
    Monitor,
    Form,
}

enum Action {
    CompareFirst,
    CompareSecond(Report),
    Import,
    Export(Report),
    Storage,
    Gpu,
    StorageBenchmark { full: bool, direct: bool },
    SaveProfile,
    LoadProfile,
}

struct Form {
    action: Action,
    text: String,
    message: String,
    back: Screen,
    drives: Vec<PathBuf>,
    drive: usize,
    default_directory: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Left,
    Right,
}

struct App {
    screen: Screen,
    panel: Panel,
    return_to: Screen,
    menu: usize,
    cpu_menu: usize,
    custom: Custom,
    history_selection: usize,
    history: Vec<Record>,
    history_directory: Option<PathBuf>,
    history_notice: Option<String>,
    report: Record,
    status: String,
    scroll: (u16, u16),
    job: Option<Job>,
    quitting: bool,
    cancelling: bool,
    return_after_cancel: bool,
    samples: usize,
    thread_limit: usize,
    monitor: monitor::Monitor,
    started: Option<Instant>,
    expected: Duration,
    form: Option<Form>,
    export_mode: bool,
    portable: bool,
    welcome: bool,
    summary: Vec<String>,
    details: bool,
}

impl App {
    fn new(portable: bool) -> Self {
        let history_directory = history::directory(portable);
        let mut history_notice = None;
        let history = if let Some(path) = &history_directory {
            history::load(path).unwrap_or_else(|error| {
                history_notice = Some(format!("Could not load history: {error}"));
                Vec::new()
            })
        } else {
            history_notice = Some("History is available for this session only.".into());
            Vec::new()
        };
        let thread_limit = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(256);
        let mut custom = Custom::new(thread_limit);
        if let Some(path) = &history_directory {
            custom.load(path, thread_limit);
        }
        let welcome = history_directory
            .as_ref()
            .is_none_or(|path| !path.join("welcome-v1").is_file());
        let mut app = Self {
            screen: Screen::Menu,
            panel: Panel::Left,
            return_to: Screen::Menu,
            menu: 0,
            cpu_menu: 0,
            custom,
            history_selection: 0,
            history,
            history_directory,
            history_notice,
            report: Record {
                title: String::new(),
                lines: Vec::new(),
                measured: None,
            },
            status: String::new(),
            scroll: (0, 0),
            job: None,
            quitting: false,
            cancelling: false,
            return_after_cancel: false,
            samples: 0,
            thread_limit,
            monitor: monitor::Monitor::default(),
            started: None,
            expected: Duration::ZERO,
            form: None,
            export_mode: false,
            portable,
            welcome,
            summary: Vec::new(),
            details: true,
        };
        if welcome {
            app.display("Welcome to RustBench", help_lines());
        }
        app
    }

    fn run(&mut self, terminal: &mut Console) -> io::Result<()> {
        let mut redraw = true;
        while !self.quitting || self.job.is_some() {
            redraw |= self.poll_job();
            redraw |= self.monitor.tick(
                self.job.is_some() || self.screen == Screen::Monitor,
                self.job.as_ref().is_some_and(|job| job.thermal_guard),
                self.job.is_some(),
            );
            if redraw {
                terminal.draw(|frame| view::draw(frame, self))?;
            }
            redraw = false;
            if event::poll(Duration::from_millis(100))? {
                match event::read()? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        self.key(key);
                        redraw = true;
                    }
                    Event::Resize(..) => redraw = true,
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn show(&mut self, screen: Screen, panel: Panel) {
        self.screen = screen;
        self.panel = panel;
        self.scroll = (0, 0);
    }

    fn key(&mut self, key: KeyEvent) {
        if self.screen == Screen::Form {
            self.form_key(key);
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            self.cancel();
            return;
        }
        if matches!(key.code, KeyCode::Char('q' | 'Q')) {
            self.quitting = true;
            self.cancel();
            return;
        }
        if self.quitting {
            return;
        }
        if self.welcome && matches!(key.code, KeyCode::Enter | KeyCode::Esc) {
            self.welcome = false;
            if let Some(path) = &self.history_directory {
                let _ = std::fs::create_dir_all(path)
                    .and_then(|()| std::fs::write(path.join("welcome-v1"), b"1\n"));
            }
            self.show(Screen::Menu, Panel::Left);
            return;
        }
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => {
                self.panel = match self.panel {
                    Panel::Left => Panel::Right,
                    Panel::Right => Panel::Left,
                };
            }
            KeyCode::Esc => match self.screen {
                Screen::Report if self.job.is_some() => {
                    self.return_after_cancel = true;
                    self.cancel();
                }
                Screen::Report => self.show(self.return_to, Panel::Left),
                Screen::Cpu | Screen::Custom | Screen::History | Screen::Monitor | Screen::Form => {
                    self.show(Screen::Menu, Panel::Left)
                }
                Screen::Menu => self.panel = Panel::Left,
            },
            KeyCode::Up | KeyCode::Down => self.vertical(key.code == KeyCode::Down),
            KeyCode::Left | KeyCode::Right => {
                let forward = key.code == KeyCode::Right;
                if self.screen == Screen::Custom && self.panel == Panel::Left {
                    self.custom.adjust(forward, self.thread_limit);
                } else if self.panel == Panel::Right {
                    self.scroll.1 = offset(self.scroll.1, forward, 8, self.report_width());
                }
            }
            KeyCode::Enter if key.kind == KeyEventKind::Press => self.select(),
            KeyCode::Char('d' | 'D')
                if self.screen == Screen::Report && !self.summary.is_empty() =>
            {
                self.details = !self.details;
                self.scroll = (0, 0);
            }
            KeyCode::Char('i' | 'I') if self.screen == Screen::History => {
                self.open_form(Action::Import, Screen::History);
            }
            KeyCode::Char('e' | 'E') if self.screen == Screen::Report && self.job.is_none() => {
                if let Some(report) = self.report.measured.clone() {
                    self.open_form(Action::Export(report), Screen::Report);
                }
            }
            _ => {}
        }
    }

    fn vertical(&mut self, forward: bool) {
        if self.panel == Panel::Right
            && matches!(
                self.screen,
                Screen::Report | Screen::History | Screen::Monitor
            )
        {
            let bound = self.visible_lines().len().saturating_sub(1) as u16;
            self.scroll.0 = offset(self.scroll.0, forward, 1, bound);
            return;
        }
        match self.screen {
            Screen::Menu => self.menu = move_selection(self.menu, MENU.len(), forward),
            Screen::Cpu => self.cpu_menu = move_selection(self.cpu_menu, CPU_MENU.len(), forward),
            Screen::Custom => {
                self.custom.selection = move_selection(self.custom.selection, Custom::ROWS, forward)
            }
            Screen::History => {
                self.history_selection =
                    move_selection(self.history_selection, self.history.len(), forward);
                self.scroll = (0, 0);
            }
            Screen::Report | Screen::Monitor | Screen::Form => {}
        }
    }

    fn visible_lines(&self) -> &[String] {
        match self.screen {
            Screen::Report if !self.details && !self.summary.is_empty() => &self.summary,
            Screen::Report => &self.report.lines,
            Screen::Monitor => &self.monitor.lines,
            Screen::History => self
                .history
                .get(self.history_selection)
                .map_or(&[], |record| &record.lines),
            _ => &[],
        }
    }

    fn report_width(&self) -> u16 {
        self.visible_lines()
            .iter()
            .map(|line| line.chars().count())
            .max()
            .unwrap_or(0)
            .saturating_sub(1) as u16
    }

    fn select(&mut self) {
        match self.screen {
            Screen::Menu => self.select_menu(),
            Screen::Cpu => self.select_cpu(),
            Screen::Custom if self.panel == Panel::Left => {
                if self.custom.selection == Custom::ROWS - 3 {
                    self.open_form(Action::SaveProfile, Screen::Custom);
                } else if self.custom.selection == Custom::ROWS - 2 {
                    self.open_form(Action::LoadProfile, Screen::Custom);
                } else if self.custom.selection == Custom::ROWS - 1 {
                    let groups = self.custom.groups();
                    if !groups.is_empty() {
                        if let Some(path) = &self.history_directory {
                            if let Err(error) = self.custom.save(path) {
                                self.history_notice =
                                    Some(format!("Could not save profile: {error}"));
                            }
                        }
                        self.start(
                            "Custom Benchmark",
                            self.custom.options,
                            Plan::Groups(groups),
                        );
                    }
                } else {
                    self.custom.adjust(true, self.thread_limit);
                }
            }
            Screen::History => {
                if let Some(record) = self.history.get(self.history_selection) {
                    if self.export_mode {
                        if let Some(report) = record.measured.clone() {
                            self.open_form(Action::Export(report), Screen::History);
                        } else {
                            self.history_notice =
                                Some("This legacy record has no raw samples to export.".into());
                        }
                        return;
                    }
                    self.report = record.clone();
                    self.summary = record
                        .measured
                        .as_ref()
                        .map(Report::beginner_summary)
                        .unwrap_or_default();
                    self.details = self.summary.is_empty();
                    self.status = "Saved result".into();
                    self.return_to = Screen::History;
                    self.show(Screen::Report, Panel::Right);
                }
            }
            _ => {}
        }
    }

    fn select_menu(&mut self) {
        let mut options = self.default_options();
        match self.menu {
            0 => {
                options.duration = Duration::from_millis(100);
                options.samples = 2;
                self.start(
                    MENU[0].0,
                    options,
                    Plan::System {
                        full: false,
                        storage: None,
                    },
                );
            }
            1 | 5 => self.open_form(
                Action::StorageBenchmark {
                    full: self.menu == 1,
                    direct: false,
                },
                Screen::Menu,
            ),
            2 => self.show(Screen::Cpu, Panel::Left),
            3 => self.open_form(Action::Gpu, Screen::Menu),
            4 => self.start(MENU[4].0, options, Plan::Groups(vec![Group::Ram])),
            6 => self.show(Screen::Custom, Panel::Left),
            7 => self.show(Screen::Monitor, Panel::Right),
            8 => self.display(MENU[8].0, system::information()),
            9 | 11 => {
                self.export_mode = self.menu == 11;
                self.show(Screen::History, Panel::Left);
            }
            10 => self.open_form(Action::CompareFirst, Screen::Menu),
            12 => self.open_form(Action::Storage, Screen::Menu),
            13 => self.display(MENU[13].0, help_lines()),
            14 => self.start(MENU[14].0, options, Plan::Diagnostics),
            15 => self.quitting = true,
            _ => unreachable!("menu selection is bounded"),
        }
    }

    fn default_options(&self) -> CpuOptions {
        CpuOptions {
            full: false,
            duration: Duration::from_secs(1),
            threads: self.thread_limit,
            samples: 3,
        }
    }

    fn select_cpu(&mut self) {
        let mut options = self.default_options();
        let plan = match self.cpu_menu {
            0 => Plan::Quick,
            1 => Plan::Groups(Group::ALL.to_vec()),
            2 => {
                options.threads = 1;
                Plan::Quick
            }
            3 => Plan::Groups(vec![Group::Scaling]),
            4 => Plan::Groups(vec![Group::Arithmetic, Group::Branches]),
            5 => Plan::Groups(vec![Group::Cache]),
            6 => Plan::Groups(vec![Group::Applications]),
            _ => unreachable!("menu selection is bounded"),
        };
        self.start(CPU_MENU[self.cpu_menu].0, options, plan);
    }

    fn start(&mut self, title: &str, options: CpuOptions, plan: Plan) {
        self.monitor.request_stop();
        self.return_to = self.screen;
        self.show(Screen::Report, Panel::Right);
        self.details = true;
        self.summary.clear();
        self.report = Record {
            title: title.into(),
            lines: vec![format!(
                "{} ms/sample | {} samples | worker limit {}",
                options.duration.as_millis(),
                options.samples,
                options.threads
            )],
            measured: Some(Report::new(options)),
        };
        let logical = std::thread::available_parallelism().map_or(1, usize::from);
        let scale = options
            .threads
            .min(logical)
            .next_power_of_two()
            .trailing_zeros()
            + 1;
        let features = crate::benchmarks::full::hardware::Hardware::detect();
        let rows: u32 = match &plan {
            Plan::Diagnostics => {
                self.report.measured = None;
                self.report.lines.clear();
                0
            }
            Plan::Quick => {
                if options.threads == 1 {
                    2
                } else {
                    4
                }
            }
            Plan::Groups(groups) => groups
                .iter()
                .map(|group| match group {
                    Group::Arithmetic => {
                        4 + u32::from(features.avx2) * 3 + u32::from(features.avx512) * 3
                    }
                    Group::Applications => 4,
                    Group::Cache => 6,
                    Group::Branches => 2,
                    Group::Scaling => scale,
                    Group::Ram => 8 + scale,
                    Group::RamSweep => 4 * scale,
                    Group::Integrity => 0,
                })
                .sum(),
            Plan::System { full, storage } => {
                let cpu = if *full {
                    16 + scale + 3 * (u32::from(features.avx2) + u32::from(features.avx512))
                } else {
                    if options.threads == 1 {
                        2
                    } else {
                        4
                    }
                };
                cpu + 8
                    + scale
                    + crate::benchmarks::gpu::MAX_WORKLOAD_ROWS
                    + if storage.is_some() { 7 } else { 0 }
            }
            Plan::Storage(..) => 7,
            Plan::Gpu(..) => crate::benchmarks::gpu::MAX_WORKLOAD_ROWS,
        };
        self.expected =
            (options.duration * options.samples as u32 + Duration::from_millis(250)) * rows;
        self.started = Some(Instant::now());
        self.samples = options.samples;
        self.cancelling = false;
        self.return_after_cancel = false;
        match Job::spawn(options, plan) {
            Ok(job) => {
                self.job = Some(job);
                self.status = "Preparing benchmark".into();
            }
            Err(error) => self.status = format!("Could not start benchmark: {error}"),
        }
    }

    fn cancel(&mut self) {
        if self.job.is_some() {
            cancellation::request();
            self.cancelling = true;
            self.status = "Cancelling benchmark…".into();
        }
    }

    fn poll_job(&mut self) -> bool {
        let Some(job) = &mut self.job else {
            return false;
        };
        let finished = job.finished();
        let mut changed = false;
        for update in job.updates.try_iter() {
            changed = true;
            match update {
                Update::Line(line) => self.report.lines.push(line),
                Update::Metric(metric) => {
                    if let Some(report) = &mut self.report.measured {
                        report.metrics.push(metric);
                    }
                }
                Update::Phase { workload, sample } if !self.cancelling => {
                    self.status = if sample == 0 {
                        format!("{workload}\nWarm-up")
                    } else {
                        format!("{workload}\nSample {sample}/{}", self.samples)
                    };
                }
                Update::Phase { .. } => {}
            }
        }
        let Some(result) = finished else {
            return changed;
        };
        self.job = None;
        if let Some(report) = &mut self.report.measured {
            report.telemetry = self.monitor.report_lines();
            self.report.lines.extend(report.telemetry.iter().cloned());
        }
        let elapsed = self.started.take().map(|started| started.elapsed());
        if result.is_err() {
            self.report.measured = None;
        }
        if self.return_after_cancel {
            self.show(self.return_to, Panel::Left);
        }
        self.status = match result {
            Ok(failures) => {
                if let Some(report) = &self.report.measured {
                    self.report.lines.extend(report.lines());
                    self.summary = report.beginner_summary();
                    if let Some(elapsed) = elapsed {
                        let time =
                            format!("Benchmark elapsed time: {:.1} s.", elapsed.as_secs_f64());
                        self.summary.insert(1, time.clone());
                        self.report.lines.push(time);
                    }
                    self.summary.extend(
                        self.report
                            .lines
                            .iter()
                            .filter(|line| line.contains(" skipped:") || line.contains(" failed:"))
                            .cloned(),
                    );
                    self.details = false;
                    self.scroll = (0, 0);
                    self.panel = Panel::Right;
                }
                self.history.insert(0, self.report.clone());
                self.history.truncate(history::LIMIT);
                self.history_selection = 0;
                if let Some(path) = &self.history_directory {
                    if let Err(error) = history::save(path, &self.report) {
                        self.history_notice = Some(format!("Could not save result: {error}"));
                        self.status = "Complete. Result retained for this session.".into();
                        return true;
                    }
                }
                if failures == 0 {
                    "Benchmark complete".into()
                } else {
                    format!("Benchmark complete with {failures} failed categories")
                }
            }
            Err(error)
                if error.kind() == io::ErrorKind::Interrupted
                    && cancellation::thermal_requested() =>
            {
                self.report.lines.extend(
                    self.monitor
                        .lines
                        .iter()
                        .filter(|line| line.starts_with("Thermal stop"))
                        .cloned(),
                );
                "Cancelled by Radeon temperature guard.".into()
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                "Cancelled. Completed rows are shown below.".into()
            }
            Err(error) => format!("Benchmark failed: {error}"),
        };
        true
    }

    fn display(&mut self, title: &str, lines: Vec<String>) {
        self.return_to = Screen::Menu;
        self.report = Record {
            title: title.into(),
            lines,
            measured: None,
        };
        self.status.clear();
        self.summary.clear();
        self.details = true;
        self.show(Screen::Report, Panel::Right);
    }

    fn open_form(&mut self, action: Action, back: Screen) {
        let message = if matches!(action, Action::Storage) {
            format!("Current directory: {}\n{}\nEnter a new directory for this session. Set RUSTBENCH_HOME for future standard launches.",
                self.history_directory.as_deref().map_or_else(|| "N/A".into(), |path| path.display().to_string()),
                if self.portable { "Portable launch stores data beside the executable by default." } else { "Standard launch uses local application data." })
        } else if matches!(action, Action::Gpu) {
            match crate::benchmarks::gpu::list() {
                Ok(list) if list.is_empty() => "No hardware GPU detected. Check the installed driver.".into(),
                Ok(list) => format!("Enter selects an adapter automatically. Type an index to select a specific backend.\n\n{}", list.join("\n")),
                Err(error) => format!("GPU adapter enumeration failed: {error}"),
            }
        } else if let Action::StorageBenchmark { full, .. } = &action {
            let note = if *full {
                "F2 runs without storage."
            } else {
                "The target directory is created if needed."
            };
            format!("Type a directory, or use Up/Down to select a drive. Enter uses the default when blank.\n{note}")
        } else {
            String::new()
        };
        let storage = matches!(action, Action::StorageBenchmark { .. });
        let default_directory = storage.then(crate::benchmarks::storage::default_directory);
        let drives = if storage {
            crate::benchmarks::storage::drive_directories()
        } else {
            Vec::new()
        };
        self.form = Some(Form {
            action,
            text: String::new(),
            message,
            back,
            drives,
            drive: 0,
            default_directory,
        });
        self.show(Screen::Form, Panel::Left);
    }

    fn form_key(&mut self, key: KeyEvent) {
        if matches!(key.code, KeyCode::Char('q' | 'Q'))
            && key.modifiers.contains(KeyModifiers::CONTROL)
        {
            self.quitting = true;
            return;
        }
        let Some(form) = &mut self.form else { return };
        match key.code {
            KeyCode::Esc => {
                let back = form.back;
                self.form = None;
                let panel = if back == Screen::Report {
                    Panel::Right
                } else {
                    Panel::Left
                };
                self.show(back, panel);
            }
            KeyCode::Backspace => {
                form.text.pop();
            }
            KeyCode::Tab if matches!(form.action, Action::StorageBenchmark { .. }) => {
                if let Action::StorageBenchmark { direct, .. } = &mut form.action {
                    *direct = !*direct;
                }
            }
            KeyCode::Up | KeyCode::Down if !form.drives.is_empty() => {
                form.drive =
                    move_selection(form.drive, form.drives.len() + 1, key.code == KeyCode::Down);
                form.text = form.drive.checked_sub(1).map_or_else(String::new, |index| {
                    form.drives[index].display().to_string()
                });
            }
            KeyCode::F(2) if matches!(form.action, Action::StorageBenchmark { full: true, .. }) => {
                self.submit_form(true);
            }
            KeyCode::Char(c)
                if c.is_control()
                    || key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {}
            KeyCode::Char(c) if form.text.len() < 1024 => form.text.push(c),
            KeyCode::Enter
                if key.kind == KeyEventKind::Press
                    && (!form.text.trim().is_empty()
                        || form.default_directory.is_some()
                        || matches!(form.action, Action::Gpu)) =>
            {
                self.submit_form(false)
            }
            _ => {}
        }
    }

    fn submit_form(&mut self, skip_storage: bool) {
        let Some(mut form) = self.form.take() else {
            return;
        };
        let path = PathBuf::from(form.text.trim().trim_matches('"'));
        let result = match &form.action {
            Action::Gpu => {
                let adapter = if form.text.trim().is_empty() {
                    Ok(None)
                } else {
                    form.text
                        .trim()
                        .parse::<usize>()
                        .map(Some)
                        .map_err(|_| io::Error::other("Enter an adapter index from the list"))
                };
                match adapter {
                    Ok(adapter) => {
                        self.screen = form.back;
                        self.start(
                            MENU[3].0,
                            self.default_options(),
                            Plan::Gpu(crate::benchmarks::gpu::Selection {
                                adapter,
                                backend: None,
                            }),
                        );
                        return;
                    }
                    Err(error) => Err(error),
                }
            }
            Action::CompareFirst => match Report::load(&path) {
                Ok(report) => return self.open_form(Action::CompareSecond(report), form.back),
                Err(error) => Err(error),
            },
            Action::CompareSecond(first) => {
                match Report::load(&path).and_then(|second| first.comparison(&second)) {
                    Ok(lines) => return self.display("Compare Results", lines),
                    Err(error) => Err(error),
                }
            }
            Action::Import => Report::load(&path)
                .and_then(|report| {
                    let record = Record {
                        title: format!("Imported: {}", report.machine),
                        lines: report.result_lines(),
                        measured: Some(report),
                    };
                    self.history.insert(0, record.clone());
                    self.history.truncate(history::LIMIT);
                    self.history_selection = 0;
                    self.history_directory
                        .as_ref()
                        .map_or(Ok(()), |dir| history::save(dir, &record))
                })
                .map(|()| "Imported into history"),
            Action::Export(report) => report.export(&path).map(|()| "Report exported"),
            Action::Storage => history::load(&path).map(|records| {
                self.history_directory = Some(path.clone());
                self.history = records;
                self.history_selection = 0;
                self.custom.load(&path, self.thread_limit);
                "Storage directory updated for this session"
            }),
            Action::StorageBenchmark { full, direct } => {
                let options = self.default_options();
                self.screen = form.back;
                let path = if path.as_os_str().is_empty() {
                    form.default_directory
                        .expect("storage forms have a default directory")
                } else {
                    path
                };
                if *full {
                    let storage = (!skip_storage).then_some((path, *direct));
                    self.start(
                        MENU[1].0,
                        options,
                        Plan::System {
                            full: true,
                            storage,
                        },
                    );
                } else {
                    self.start(MENU[5].0, options, Plan::Storage(path, *direct));
                }
                return;
            }
            Action::SaveProfile => self.custom.save_named(&path).map(|()| "Profile saved"),
            Action::LoadProfile => self
                .custom
                .read_file(&path, self.thread_limit)
                .map(|()| "Profile loaded"),
        };
        form.message = result.map_or_else(|error| error.to_string(), str::to_owned);
        self.form = Some(form);
    }

    fn timing(&self) -> String {
        self.started.map_or_else(String::new, |start| {
            let elapsed = start.elapsed();
            let eta = self
                .expected
                .checked_sub(elapsed)
                .filter(|duration| !duration.is_zero())
                .map_or_else(
                    || "N/A".into(),
                    |duration| format!("~{} s", duration.as_secs().max(1)),
                );
            format!("Elapsed {} s | Remaining {eta}", elapsed.as_secs())
        })
    }
}

fn help_lines() -> Vec<String> {
    [
        concat!("RustBench ", env!("RUSTBENCH_VERSION"), " | MIT license"),
        "Use Up/Down to select, Enter to open, Tab to switch panels, and Esc to go back.",
        "Ctrl+C cancels the current benchmark. Q quits and restores the terminal.",
        "D switches between the short summary and detailed results. E exports a completed run.",
        "GB/s and MB/s: billions and millions of bytes transferred per second.",
        "Gop/s: billions of operations performed per second for the named workload.",
        "IOPS: completed input/output operations per second.",
        "Nanoseconds (ns): billionths of a second. Milliseconds (ms): thousandths of a second.",
        "Start with Quick System Benchmark. Ratings need comparable population data.",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn move_selection(current: usize, count: usize, forward: bool) -> usize {
    match (count, forward) {
        (0, _) => 0,
        (count, true) => (current + 1) % count,
        (count, false) => (current + count - 1) % count,
    }
}

fn offset(value: u16, forward: bool, step: u16, maximum: u16) -> u16 {
    if forward {
        value.saturating_add(step).min(maximum)
    } else {
        value.saturating_sub(step)
    }
}

struct Custom {
    selection: usize,
    enabled: [bool; Custom::GROUPS.len()],
    options: CpuOptions,
}

impl Custom {
    const GROUPS: [Group; 7] = [
        Group::Arithmetic,
        Group::Applications,
        Group::Cache,
        Group::Branches,
        Group::Scaling,
        Group::Ram,
        Group::Integrity,
    ];
    const ROWS: usize = Self::GROUPS.len() + 6;

    fn new(threads: usize) -> Self {
        Self {
            selection: 0,
            enabled: [true, true, false, false, false, false, false],
            options: CpuOptions {
                full: true,
                duration: Duration::from_millis(500),
                threads,
                samples: 3,
            },
        }
    }

    fn groups(&self) -> Vec<Group> {
        Self::GROUPS
            .into_iter()
            .zip(self.enabled)
            .filter_map(|(group, enabled)| enabled.then_some(group))
            .collect()
    }

    fn adjust(&mut self, forward: bool, limit: usize) {
        if let Some(enabled) = self.enabled.get_mut(self.selection) {
            *enabled = !*enabled;
            return;
        }
        match self.selection - self.enabled.len() {
            0 => {
                let step = self.options.duration.as_millis() as usize / 100 - 1;
                self.options.duration =
                    Duration::from_millis((move_selection(step, 50, forward) as u64 + 1) * 100);
            }
            1 => self.options.samples = move_selection(self.options.samples - 2, 10, forward) + 2,
            2 => {
                self.options.threads = move_selection(self.options.threads - 1, limit, forward) + 1
            }
            _ => {}
        }
    }

    fn load(&mut self, directory: &std::path::Path, limit: usize) {
        let _ = self.read_file(&directory.join("profile-v1.txt"), limit);
    }

    fn read_file(&mut self, path: &std::path::Path, limit: usize) -> io::Result<()> {
        use std::io::Read;
        let mut text = String::new();
        std::fs::File::open(path)?
            .take(129)
            .read_to_string(&mut text)?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid RustBench v1 profile");
        if text.len() > 128 {
            return Err(invalid());
        }
        let words: Vec<_> = text.split_whitespace().collect();
        let [mask, ms, samples, threads] = words.as_slice() else {
            return Err(invalid());
        };
        let (Ok(mask), Ok(ms), Ok(samples), Ok(threads)) = (
            mask.parse::<u8>(),
            ms.parse::<u64>(),
            samples.parse::<usize>(),
            threads.parse::<usize>(),
        ) else {
            return Err(invalid());
        };
        if !(1..128).contains(&mask)
            || !(100..=5000).contains(&ms)
            || !ms.is_multiple_of(100)
            || !(2..=11).contains(&samples)
            || !(1..=256).contains(&threads)
        {
            return Err(invalid());
        }
        self.enabled = std::array::from_fn(|index| (mask & (1 << index)) != 0);
        self.options.duration = Duration::from_millis(ms);
        self.options.samples = samples;
        self.options.threads = threads.min(limit);
        Ok(())
    }

    fn save(&self, directory: &std::path::Path) -> io::Result<()> {
        std::fs::create_dir_all(directory)?;
        std::fs::write(directory.join("profile-v1.txt"), self.encode()?)
    }

    fn save_named(&self, path: &std::path::Path) -> io::Result<()> {
        use std::io::Write;
        let text = self.encode()?;
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)?
            .write_all(text.as_bytes())
    }

    fn encode(&self) -> io::Result<String> {
        let mask: u8 = self
            .enabled
            .iter()
            .enumerate()
            .fold(0, |mask, (index, enabled)| {
                mask | (u8::from(*enabled) << index)
            });
        if mask == 0 {
            return Err(io::Error::other("Enable at least one benchmark group"));
        }
        Ok(format!(
            "{mask} {} {} {}\n",
            self.options.duration.as_millis(),
            self.options.samples,
            self.options.threads
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn menu_and_terminal_frames_follow_navigation() {
        let mut app = App::new(true);
        app.welcome = false;
        app.show(Screen::Menu, Panel::Left);
        app.menu = 2;
        let mut terminal = Terminal::new(TestBackend::new(100, 25)).unwrap();
        terminal.draw(|frame| view::draw(frame, &app)).unwrap();
        let mut narrow = Terminal::new(TestBackend::new(30, 8)).unwrap();
        narrow.draw(|frame| view::draw(frame, &app)).unwrap();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.key(key(KeyCode::Enter));
        assert!(app.screen == Screen::Cpu);
        app.key(key(KeyCode::Down));
        assert_eq!(app.cpu_menu, 1);
        app.key(key(KeyCode::Tab));
        assert!(app.panel == Panel::Right);
        app.key(key(KeyCode::Esc));
        app.menu = 0;
        app.key(key(KeyCode::Up));
        assert_eq!(app.menu, MENU.len() - 1);
        app.key(key(KeyCode::Enter));
        assert!(app.quitting);
    }

    #[test]
    fn named_profiles_round_trip_without_overwriting() {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("rustbench-profile-{}-{time}", std::process::id()));
        let mut profile = Custom::new(8);
        profile.enabled[5] = true;
        profile.save_named(&path).unwrap();
        assert_eq!(
            profile.save_named(&path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let mut loaded = Custom::new(4);
        loaded.read_file(&path, 4).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(loaded.enabled, profile.enabled);
        assert_eq!(loaded.options.threads, 4);
    }
}
