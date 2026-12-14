//! The Mac notch's tools on this PC (`pc-notch`): a Todo list, water with reminders, a Pomodoro, and the quick note,
//! with the Mac's data model and rules (NotchSync, TodoList, WaterLog, Pomodoro). This PC keeps the data in its data
//! folder, in the same files and JSON as DyskLink 1.x; a phone shows it through `notch.state` and asks for changes
//! with `notch.action`, as with a Mac. Times are epoch milliseconds.

use crate::proto::{NotchAction, NotchFocus, NotchState, NotchTask, NotchWater};
use chrono::{Datelike, Duration, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// As the Mac's TodoList: one line of 80 characters, 50 tasks.
pub const MAX_TITLE: usize = 80;
pub const MAX_TODOS: usize = 50;
pub const MAX_NOTE: usize = 4_000;
const MAX_ACTION_TEXT: usize = 8_000;
const MAX_ID: usize = 64;

pub const GOAL_CHOICES: [i32; 7] = [1000, 1500, 2000, 2500, 3000, 3500, 4000];
pub const GLASS_CHOICES: [i32; 9] = [100, 150, 200, 250, 300, 350, 400, 450, 500];
pub const INTERVAL_CHOICES: [i32; 5] = [30, 45, 60, 90, 120];
pub const FOCUS_CHOICES: [i32; 7] = [15, 20, 25, 30, 45, 50, 60];
pub const SHORT_CHOICES: [i32; 4] = [3, 5, 10, 15];
pub const LONG_CHOICES: [i32; 4] = [10, 15, 20, 30];
pub const SESSION_CHOICES: [i32; 5] = [2, 3, 4, 5, 6];

/// Days of water kept before today, enough for the week chart.
const KEPT_DAYS: i64 = 7;
const MAX_DRINK_ML: i32 = 3000;
/// A reminder this close is due now.
const EARLY_SLACK_MS: i64 = 60_000;

/// Local days, so tasks and water start over at midnight here. Any chrono time zone is one; tests use a fixed offset.
pub trait Calendar: Send + Sync {
    /// The start of the local day holding [ms].
    fn day_start(&self, ms: i64) -> i64;
    /// The start of the local day [days] after the one holding [ms].
    fn day_after(&self, ms: i64, days: i64) -> i64;
    /// [hour]:00 on the local day holding [ms]; 24 is the next day's start.
    fn at_hour(&self, ms: i64, hour: i32) -> i64;
    /// "Mon", for the day holding [ms].
    fn weekday(&self, ms: i64) -> &'static str;
}

impl<Tz: TimeZone + Send + Sync> Calendar for Tz {
    fn day_start(&self, ms: i64) -> i64 {
        self.at_hour(ms, 0)
    }

    fn day_after(&self, ms: i64, days: i64) -> i64 {
        let date = local_date(self, ms) + Duration::days(days);
        midnight(self, date)
    }

    fn at_hour(&self, ms: i64, hour: i32) -> i64 {
        let date = local_date(self, ms);
        if hour >= 24 {
            return midnight(self, date + Duration::days(1));
        }
        at(self, date, hour.max(0) as u32)
    }

    fn weekday(&self, ms: i64) -> &'static str {
        const NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        NAMES[local_date(self, ms).weekday().num_days_from_monday() as usize]
    }
}

fn local_date<Tz: TimeZone>(zone: &Tz, ms: i64) -> NaiveDate {
    zone.timestamp_millis_opt(ms)
        .earliest()
        .map(|t| t.date_naive())
        .unwrap_or_default()
}

fn midnight<Tz: TimeZone>(zone: &Tz, date: NaiveDate) -> i64 {
    at(zone, date, 0)
}

/// [hour]:00 on [date]. An hour skipped by a clock change counts from the hour after it.
fn at<Tz: TimeZone>(zone: &Tz, date: NaiveDate, hour: u32) -> i64 {
    for h in hour..hour + 3 {
        let Some(time) = date.and_hms_opt(h.min(23), 0, 0) else {
            break;
        };
        if let Some(t) = zone.from_local_datetime(&time).earliest() {
            return t.timestamp_millis() - (h - hour) as i64 * 3_600_000;
        }
    }
    date.and_hms_opt(hour.min(23), 0, 0)
        .map(|t| t.and_utc().timestamp_millis())
        .unwrap_or(0)
}

// Todo

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TodoItem {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    #[serde(default)]
    pub done_at: Option<i64>,
}

impl TodoItem {
    pub fn is_done(&self) -> bool {
        self.done_at.is_some()
    }
}

/// Open tasks keep the order they were added in; tasks finished on an earlier day are dropped.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct TodoList {
    pub items: Vec<TodoItem>,
}

impl TodoList {
    fn toggle(&mut self, id: &str, now: i64) -> bool {
        let Some(item) = self.items.iter_mut().find(|i| i.id == id) else {
            return false;
        };
        item.done_at = if item.is_done() { None } else { Some(now) };
        true
    }

    fn drop_old(&mut self, now: i64, cal: &dyn Calendar) {
        let start = cal.day_start(now);
        self.items.retain(|i| i.done_at.is_none_or(|d| d >= start));
    }

    /// Open tasks in order, then what was finished today, newest first.
    pub fn visible(&self, now: i64, cal: &dyn Calendar) -> Vec<TodoItem> {
        let start = cal.day_start(now);
        let mut done: Vec<TodoItem> = self
            .items
            .iter()
            .filter(|i| i.done_at.is_some_and(|d| d >= start))
            .cloned()
            .collect();
        done.sort_by_key(|i| std::cmp::Reverse(i.done_at));
        let mut list: Vec<TodoItem> = self
            .items
            .iter()
            .filter(|i| !i.is_done())
            .cloned()
            .collect();
        list.extend(done);
        list
    }

    pub fn done_today(&self, now: i64, cal: &dyn Calendar) -> usize {
        let start = cal.day_start(now);
        self.items
            .iter()
            .filter(|i| i.done_at.is_some_and(|d| d >= start))
            .count()
    }
}

/// The first line, trimmed, at most [MAX_TITLE] characters.
pub fn clean_title(text: &str) -> String {
    let line = text.trim().split(['\n', '\r']).next().unwrap_or("");
    line.trim()
        .chars()
        .take(MAX_TITLE)
        .collect::<String>()
        .trim()
        .to_string()
}

// Water

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct WaterEntry {
    pub at: i64,
    pub ml: i32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct WaterSettings {
    pub goal_ml: i32,
    pub glass_ml: i32,
    pub remind_every_minutes: i32,
    pub reminds: bool,
    /// Reminders only come between these hours, so none arrive at night.
    pub from_hour: i32,
    pub to_hour: i32,
}

impl Default for WaterSettings {
    fn default() -> Self {
        WaterSettings {
            goal_ml: 2000,
            glass_ml: 250,
            remind_every_minutes: 60,
            reminds: false,
            from_hour: 8,
            to_hour: 21,
        }
    }
}

impl WaterSettings {
    /// Values outside the lists, from an older or edited file, fall back to the defaults.
    pub fn checked(self) -> WaterSettings {
        let standard = WaterSettings::default();
        let hours_ok = (0..=23).contains(&self.from_hour)
            && (1..=24).contains(&self.to_hour)
            && self.from_hour < self.to_hour;
        WaterSettings {
            goal_ml: pick(self.goal_ml, &GOAL_CHOICES, standard.goal_ml),
            glass_ml: pick(self.glass_ml, &GLASS_CHOICES, standard.glass_ml),
            remind_every_minutes: pick(
                self.remind_every_minutes,
                &INTERVAL_CHOICES,
                standard.remind_every_minutes,
            ),
            reminds: self.reminds,
            from_hour: if hours_ok {
                self.from_hour
            } else {
                standard.from_hour
            },
            to_hour: if hours_ok {
                self.to_hour
            } else {
                standard.to_hour
            },
        }
    }
}

fn pick(value: i32, choices: &[i32], standard: i32) -> i32 {
    if choices.contains(&value) {
        value
    } else {
        standard
    }
}

/// What was drunk here, and when the last reminder came. Reminders come every N minutes after the last drink or
/// reminder, only between the chosen hours, and stop once today's goal is reached.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct WaterLog {
    pub settings: WaterSettings,
    pub entries: Vec<WaterEntry>,
    pub last_reminder: Option<i64>,
}

impl WaterLog {
    fn add(&mut self, ml: i32, now: i64) {
        if (1..=MAX_DRINK_ML).contains(&ml) {
            self.entries.push(WaterEntry { at: now, ml });
        }
    }

    /// Takes back the most recent drink of today.
    fn undo(&mut self, now: i64, cal: &dyn Calendar) {
        let start = cal.day_start(now);
        if let Some(index) = self.entries.iter().rposition(|e| e.at >= start) {
            self.entries.remove(index);
        }
    }

    fn drop_old(&mut self, now: i64, cal: &dyn Calendar) {
        let limit = cal.day_after(now, -KEPT_DAYS);
        self.entries.retain(|e| e.at >= limit);
    }

    /// What was drunk on the day holding [ms].
    pub fn total(&self, ms: i64, cal: &dyn Calendar) -> i32 {
        let start = cal.day_start(ms);
        let end = cal.day_after(ms, 1);
        self.entries
            .iter()
            .filter(|e| e.at >= start && e.at < end)
            .map(|e| e.ml)
            .sum()
    }

    pub fn fraction(&self, now: i64, cal: &dyn Calendar) -> f32 {
        (self.total(now, cal) as f32 / self.settings.goal_ml.max(1) as f32).clamp(0.0, 1.0)
    }

    /// Today and the six days before it, oldest first, as a short day name and the amount.
    pub fn week(&self, now: i64, cal: &dyn Calendar) -> Vec<(&'static str, i32)> {
        (0..7)
            .rev()
            .map(|back| {
                let day = cal.day_after(now, -back);
                (cal.weekday(day), self.total(day, cal))
            })
            .collect()
    }

    /// When the next reminder should come, or None when reminders are off or never fit in the hours.
    pub fn next_reminder(&self, now: i64, cal: &dyn Calendar) -> Option<i64> {
        if !self.settings.reminds {
            return None;
        }
        let interval = self.settings.remind_every_minutes as i64 * 60_000;
        if self.total(now, cal) < self.settings.goal_ml {
            let last_drink = self.entries.iter().map(|e| e.at).max();
            let since = last_drink.into_iter().chain(self.last_reminder).max();
            if let Some((at, end)) = self.reminder_on(now, since, interval, cal) {
                let due = at.max(now);
                if due < end {
                    return Some(due);
                }
            }
        }
        // Goal reached or past the hours: the first one tomorrow. Nothing is drunk tomorrow yet.
        self.reminder_on(cal.day_after(now, 1), None, interval, cal)
            .map(|(at, _)| at)
    }

    /// Due now, allowing a little early.
    pub fn is_reminder_due(&self, now: i64, cal: &dyn Calendar) -> bool {
        self.next_reminder(now, cal)
            .is_some_and(|at| at <= now + EARLY_SLACK_MS)
    }

    /// The reminder on the day holding [day], and the end of that day's hours, if the interval fits in them.
    fn reminder_on(
        &self,
        day: i64,
        since: Option<i64>,
        interval: i64,
        cal: &dyn Calendar,
    ) -> Option<(i64, i64)> {
        let start = cal.at_hour(day, self.settings.from_hour);
        let end = cal.at_hour(day, self.settings.to_hour);
        let at = since.unwrap_or(start).max(start) + interval;
        (at < end).then_some((at, end))
    }
}

/// "1.5 L" for 1500, "750 ml" for 750.
pub fn amount(ml: i32) -> String {
    if ml < 1000 {
        return format!("{ml} ml");
    }
    if ml % 1000 == 0 {
        return format!("{} L", ml / 1000);
    }
    let text = format!("{:.2}", ml as f64 / 1000.0);
    format!("{} L", text.trim_end_matches('0'))
}

// Pomodoro

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PomodoroPhase {
    #[default]
    Focus,
    ShortBreak,
    LongBreak,
}

impl PomodoroPhase {
    pub fn label(self) -> &'static str {
        match self {
            PomodoroPhase::Focus => "Focus",
            PomodoroPhase::ShortBreak => "Short break",
            PomodoroPhase::LongBreak => "Long break",
        }
    }

    /// As `notch.state` names it.
    pub fn wire(self) -> &'static str {
        match self {
            PomodoroPhase::Focus => "focus",
            PomodoroPhase::ShortBreak => "shortBreak",
            PomodoroPhase::LongBreak => "longBreak",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PomodoroSettings {
    pub focus_minutes: i32,
    pub short_break_minutes: i32,
    pub long_break_minutes: i32,
    /// Focus rounds before the long break.
    pub sessions: i32,
}

impl Default for PomodoroSettings {
    fn default() -> Self {
        PomodoroSettings {
            focus_minutes: 25,
            short_break_minutes: 5,
            long_break_minutes: 15,
            sessions: 4,
        }
    }
}

impl PomodoroSettings {
    pub fn length_ms(&self, phase: PomodoroPhase) -> i64 {
        60_000
            * match phase {
                PomodoroPhase::Focus => self.focus_minutes,
                PomodoroPhase::ShortBreak => self.short_break_minutes,
                PomodoroPhase::LongBreak => self.long_break_minutes,
            } as i64
    }

    pub fn checked(self) -> PomodoroSettings {
        let standard = PomodoroSettings::default();
        PomodoroSettings {
            focus_minutes: pick(self.focus_minutes, &FOCUS_CHOICES, standard.focus_minutes),
            short_break_minutes: pick(
                self.short_break_minutes,
                &SHORT_CHOICES,
                standard.short_break_minutes,
            ),
            long_break_minutes: pick(
                self.long_break_minutes,
                &LONG_CHOICES,
                standard.long_break_minutes,
            ),
            sessions: pick(self.sessions, &SESSION_CHOICES, standard.sessions),
        }
    }
}

/// Focus rounds with short breaks between them, then one long break. The cycle runs on by itself until the long
/// break ends or it's reset. A running step has [ends_at]; a paused one keeps [paused_remaining].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PomodoroState {
    pub phase: PomodoroPhase,
    pub session: i32,
    pub ends_at: Option<i64>,
    pub paused_remaining: Option<i64>,
}

impl Default for PomodoroState {
    fn default() -> Self {
        PomodoroState {
            phase: PomodoroPhase::Focus,
            session: 1,
            ends_at: None,
            paused_remaining: None,
        }
    }
}

impl PomodoroState {
    pub fn is_running(&self) -> bool {
        self.ends_at.is_some()
    }

    /// False only before the first start or after a reset.
    pub fn is_started(&self) -> bool {
        *self != PomodoroState::default()
    }

    pub fn remaining(&self, now: i64, settings: &PomodoroSettings) -> i64 {
        match (self.ends_at, self.paused_remaining) {
            (Some(end), _) => (end - now).max(0),
            (None, Some(left)) => left,
            (None, None) => settings.length_ms(self.phase),
        }
    }

    pub fn progress(&self, now: i64, settings: &PomodoroSettings) -> f32 {
        let length = settings.length_ms(self.phase).max(1);
        (1.0 - self.remaining(now, settings) as f32 / length as f32).clamp(0.0, 1.0)
    }

    fn start(&self, now: i64, settings: &PomodoroSettings) -> PomodoroState {
        if self.is_running() {
            return self.clone();
        }
        PomodoroState {
            ends_at: Some(now + self.remaining(now, settings)),
            paused_remaining: None,
            ..self.clone()
        }
    }

    fn pause(&self, now: i64, settings: &PomodoroSettings) -> PomodoroState {
        if !self.is_running() {
            return self.clone();
        }
        PomodoroState {
            paused_remaining: Some(self.remaining(now, settings)),
            ends_at: None,
            ..self.clone()
        }
    }

    /// The step after this one, or None after the long break, when the cycle is over.
    fn next_step(&self, settings: &PomodoroSettings) -> Option<(PomodoroPhase, i32)> {
        match self.phase {
            PomodoroPhase::Focus => Some((
                if self.session < settings.sessions {
                    PomodoroPhase::ShortBreak
                } else {
                    PomodoroPhase::LongBreak
                },
                self.session,
            )),
            PomodoroPhase::ShortBreak => Some((PomodoroPhase::Focus, self.session + 1)),
            PomodoroPhase::LongBreak => None,
        }
    }

    /// Moves on when the running step has ended, and says which step finished. Each step starts when the last one
    /// ended, so a PC that slept catches up correctly.
    fn advance(
        &self,
        now: i64,
        settings: &PomodoroSettings,
    ) -> (PomodoroState, Option<PomodoroPhase>) {
        let Some(end) = self.ends_at.filter(|end| now >= *end) else {
            return (self.clone(), None);
        };
        match self.next_step(settings) {
            None => (PomodoroState::default(), Some(self.phase)),
            Some((phase, session)) => (
                PomodoroState {
                    phase,
                    session,
                    ends_at: Some(end + settings.length_ms(phase)),
                    paused_remaining: None,
                },
                Some(self.phase),
            ),
        }
    }

    /// Every step that has ended by [now], and the last one that finished.
    pub fn catch_up(
        &self,
        now: i64,
        settings: &PomodoroSettings,
    ) -> (PomodoroState, Option<PomodoroPhase>) {
        let mut state = self.clone();
        let mut finished = None;
        for _ in 0..settings.sessions * 2 + 1 {
            let (next, ended) = state.advance(now, settings);
            if ended.is_none() {
                break;
            }
            state = next;
            finished = ended;
        }
        (state, finished)
    }

    /// Ends this step now. A running timer goes straight on with the next step; a paused one stays paused.
    fn skip(&self, now: i64, settings: &PomodoroSettings) -> PomodoroState {
        let Some((phase, session)) = self.next_step(settings) else {
            return PomodoroState::default();
        };
        let length = settings.length_ms(phase);
        PomodoroState {
            phase,
            session,
            ends_at: self.is_running().then_some(now + length),
            paused_remaining: (!self.is_running()).then_some(length),
        }
    }

    /// "Focus 2/4", or "Long break".
    pub fn title(&self, settings: &PomodoroSettings) -> String {
        if self.phase == PomodoroPhase::LongBreak {
            self.phase.label().to_string()
        } else {
            format!(
                "{} {}/{}",
                self.phase.label(),
                self.session,
                settings.sessions
            )
        }
    }
}

/// "24:59", or "1:05:00" for an hour or more.
pub fn clock(ms: i64) -> String {
    let total = (ms.max(0) + 999) / 1000;
    let (h, m, s) = (total / 3600, total % 3600 / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct PomodoroSaved {
    pub settings: PomodoroSettings,
    pub state: PomodoroState,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
struct SavedNote {
    text: String,
    time: Option<i64>,
}

/// Everything the Tools page shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tools {
    pub todos: TodoList,
    pub water: WaterLog,
    pub pomodoro: PomodoroSaved,
    pub note: Option<String>,
    pub note_time: Option<i64>,
}

/// What a [Notch::tick] found: a Pomodoro step that ended, a water reminder that is due.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tick {
    pub finished: Option<PomodoroPhase>,
    pub next: Option<PomodoroState>,
    pub remind_water: bool,
    pub changed: bool,
}

/// The PC's Todo, water, Pomodoro, and note, saved in a folder. Every change is saved at once.
pub struct Notch {
    dir: PathBuf,
    tools: Mutex<Tools>,
    clock: Box<dyn Fn() -> i64 + Send + Sync>,
    calendar: Box<dyn Calendar>,
}

const TODO_FILE: &str = "notch-todos.json";
const WATER_FILE: &str = "notch-water.json";
const POMODORO_FILE: &str = "notch-pomodoro.json";
const NOTE_FILE: &str = "notch-note.json";

impl Notch {
    /// In [dir], on this PC's clock and time zone.
    pub fn new(dir: &Path) -> Notch {
        Notch::with(dir, Box::new(crate::now_ms), Box::new(chrono::Local))
    }

    /// With another clock and calendar, for tests.
    pub fn with(
        dir: &Path,
        clock: Box<dyn Fn() -> i64 + Send + Sync>,
        calendar: Box<dyn Calendar>,
    ) -> Notch {
        let now = clock();
        let mut todos: TodoList = read(dir, TODO_FILE).unwrap_or_default();
        todos.drop_old(now, calendar.as_ref());
        let mut water: WaterLog = read(dir, WATER_FILE).unwrap_or_default();
        water.settings = water.settings.checked();
        water.drop_old(now, calendar.as_ref());
        let mut pomodoro: PomodoroSaved = read(dir, POMODORO_FILE).unwrap_or_default();
        pomodoro.settings = pomodoro.settings.checked();
        pomodoro.state = pomodoro.state.catch_up(now, &pomodoro.settings).0;
        let note: Option<SavedNote> = read(dir, NOTE_FILE);
        let tools = Tools {
            todos,
            water,
            pomodoro,
            note: note
                .as_ref()
                .map(|n| n.text.clone())
                .filter(|t| !t.is_empty()),
            note_time: note.and_then(|n| n.time),
        };
        Notch {
            dir: dir.to_path_buf(),
            tools: Mutex::new(tools),
            clock,
            calendar,
        }
    }

    pub fn now(&self) -> i64 {
        (self.clock)()
    }

    pub fn calendar(&self) -> &dyn Calendar {
        self.calendar.as_ref()
    }

    pub fn tools(&self) -> Tools {
        self.tools.lock().unwrap().clone()
    }

    /// Changes the tools, saves what changed, and says whether anything did.
    fn change(&self, block: impl FnOnce(&mut Tools, i64, &dyn Calendar)) -> bool {
        let now = self.now();
        let mut tools = self.tools.lock().unwrap();
        let before = tools.clone();
        block(&mut tools, now, self.calendar.as_ref());
        if *tools == before {
            return false;
        }
        if tools.todos != before.todos {
            self.write(TODO_FILE, &tools.todos);
        }
        if tools.water != before.water {
            self.write(WATER_FILE, &tools.water);
        }
        if tools.pomodoro != before.pomodoro {
            self.write(POMODORO_FILE, &tools.pomodoro);
        }
        if tools.note != before.note || tools.note_time != before.note_time {
            let note = SavedNote {
                text: tools.note.clone().unwrap_or_default(),
                time: tools.note_time,
            };
            self.write(NOTE_FILE, &note);
        }
        true
    }

    /// Through a temporary file, so a crash never leaves half a file.
    fn write<T: Serialize>(&self, name: &str, value: &T) {
        let path = self.dir.join(name);
        let temp = self.dir.join(format!("{name}.tmp"));
        let saved = serde_json::to_vec(value)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                std::fs::create_dir_all(&self.dir)?;
                std::fs::write(&temp, bytes)?;
                std::fs::rename(&temp, &path)
            });
        if let Err(e) = saved {
            log::warn!("NOTCH_SAVE {name}: {e}");
        }
    }

    // Todo

    /// False when the title is empty or the list is full.
    pub fn add_todo(&self, text: &str) -> bool {
        let title = clean_title(text);
        if title.is_empty() {
            return false;
        }
        let mut added = false;
        self.change(|tools, now, cal| {
            tools.todos.drop_old(now, cal);
            if tools.todos.items.len() < MAX_TODOS {
                tools.todos.items.push(TodoItem {
                    id: uuid::Uuid::new_v4().to_string(),
                    title,
                    created_at: now,
                    done_at: None,
                });
                added = true;
            }
        });
        added
    }

    pub fn toggle_todo(&self, id: &str) -> bool {
        self.change(|tools, now, _| {
            tools.todos.toggle(id, now);
        })
    }

    pub fn delete_todo(&self, id: &str) -> bool {
        self.change(|tools, _, _| tools.todos.items.retain(|i| i.id != id))
    }

    /// An empty title leaves the task as it was.
    pub fn rename_todo(&self, id: &str, text: &str) -> bool {
        let title = clean_title(text);
        if title.is_empty() {
            return false;
        }
        self.change(|tools, _, _| {
            if let Some(item) = tools.todos.items.iter_mut().find(|i| i.id == id) {
                item.title = title;
            }
        })
    }

    pub fn clear_done(&self) -> bool {
        self.change(|tools, _, _| tools.todos.items.retain(|i| !i.is_done()))
    }

    // Water

    pub fn drink(&self) -> bool {
        self.change(|tools, now, cal| {
            let glass = tools.water.settings.glass_ml;
            tools.water.add(glass, now);
            tools.water.drop_old(now, cal);
        })
    }

    pub fn undo_drink(&self) -> bool {
        self.change(|tools, now, cal| tools.water.undo(now, cal))
    }

    pub fn set_water(&self, settings: WaterSettings) -> bool {
        self.change(|tools, _, _| tools.water.settings = settings.checked())
    }

    // Pomodoro

    /// Starts or pauses.
    pub fn toggle_pomodoro(&self) -> bool {
        self.change(|tools, now, _| {
            let saved = &mut tools.pomodoro;
            saved.state = if saved.state.is_running() {
                saved.state.pause(now, &saved.settings)
            } else {
                saved.state.start(now, &saved.settings)
            };
        })
    }

    pub fn reset_pomodoro(&self) -> bool {
        self.change(|tools, _, _| tools.pomodoro.state = PomodoroState::default())
    }

    pub fn skip_pomodoro(&self) -> bool {
        self.change(|tools, now, _| {
            let saved = &mut tools.pomodoro;
            saved.state = saved.state.skip(now, &saved.settings);
        })
    }

    /// New lengths: a timer that hasn't started takes them at once, a started one with its next step.
    pub fn set_pomodoro(&self, settings: PomodoroSettings) -> bool {
        self.change(|tools, _, _| tools.pomodoro.settings = settings.checked())
    }

    // Note

    pub fn set_note(&self, text: &str) -> bool {
        let text: String = text.chars().take(MAX_NOTE).collect();
        self.change(|tools, now, _| {
            tools.note = (!text.is_empty()).then_some(text);
            tools.note_time = Some(now);
        })
    }

    /// Moves the Pomodoro on when a step ended (catching up after sleep), drops tasks done on an earlier day, and
    /// says whether a water reminder is due, which counts as given. Called about once a second.
    pub fn tick(&self) -> Tick {
        let mut finished = None;
        let mut remind = false;
        let changed = self.change(|tools, now, cal| {
            let saved = &mut tools.pomodoro;
            let (state, ended) = saved.state.catch_up(now, &saved.settings);
            saved.state = state;
            finished = ended;
            tools.water.drop_old(now, cal);
            if tools.water.is_reminder_due(now, cal) {
                remind = true;
                tools.water.last_reminder = Some(now);
            }
            tools.todos.drop_old(now, cal);
        });
        Tick {
            finished,
            next: finished.map(|_| self.tools.lock().unwrap().pomodoro.state.clone()),
            remind_water: remind,
            changed,
        }
    }

    /// What phones get in `notch.state`.
    pub fn state(&self) -> NotchState {
        let now = self.now();
        let cal = self.calendar.as_ref();
        let tools = self.tools.lock().unwrap();
        let settings = &tools.pomodoro.settings;
        let focus = &tools.pomodoro.state;
        NotchState {
            todos: tools
                .todos
                .visible(now, cal)
                .into_iter()
                .map(|i| NotchTask {
                    done: i.is_done(),
                    id: i.id,
                    title: i.title,
                })
                .collect(),
            water: NotchWater {
                total_ml: tools.water.total(now, cal),
                goal_ml: tools.water.settings.goal_ml,
                glass_ml: tools.water.settings.glass_ml,
            },
            focus: NotchFocus {
                phase: focus.phase.wire().into(),
                session: focus.session,
                sessions: settings.sessions,
                running: focus.is_running(),
                remaining_ms: focus.remaining(now, settings),
                length_ms: settings.length_ms(focus.phase),
            },
            note: tools.note.clone(),
            note_time: tools.note_time,
        }
    }

    /// A `notch.action` from a phone. Says whether anything changed.
    pub fn apply(&self, action: &NotchAction) -> bool {
        let id = action
            .id
            .as_deref()
            .filter(|id| !id.is_empty() && id.chars().count() <= MAX_ID);
        let text: Option<String> = action
            .text
            .as_deref()
            .map(|t| t.chars().take(MAX_ACTION_TEXT).collect());
        match (action.kind.as_str(), id, text.as_deref()) {
            ("todo.add", _, Some(text)) => self.add_todo(text),
            ("todo.toggle", Some(id), _) => self.toggle_todo(id),
            ("todo.delete", Some(id), _) => self.delete_todo(id),
            ("todo.rename", Some(id), Some(text)) => self.rename_todo(id, text),
            ("note.set", _, Some(text)) => self.set_note(text),
            ("water.drink", _, _) => self.drink(),
            ("water.undo", _, _) => self.undo_drink(),
            ("focus.toggle", _, _) => self.toggle_pomodoro(),
            ("focus.reset", _, _) => self.reset_pomodoro(),
            _ => false,
        }
    }

    /// The Pomodoro's countdown for the tray while it's started, such as "Focus 1/4: 24:59".
    pub fn tray_text(&self) -> Option<String> {
        let now = self.now();
        let tools = self.tools.lock().unwrap();
        let saved = &tools.pomodoro;
        if !saved.state.is_started() {
            return None;
        }
        let left = clock(saved.state.remaining(now, &saved.settings));
        let paused = if saved.state.is_running() {
            ""
        } else {
            " (paused)"
        };
        Some(format!(
            "{}: {left}{paused}",
            saved.state.title(&saved.settings)
        ))
    }
}

fn read<T: for<'a> Deserialize<'a>>(dir: &Path, name: &str) -> Option<T> {
    let bytes = std::fs::read(dir.join(name)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The notification when a Pomodoro step ends: what ended and what comes now.
pub fn finished_text(
    finished: PomodoroPhase,
    next: Option<&PomodoroState>,
    settings: &PomodoroSettings,
) -> (String, String) {
    match finished {
        PomodoroPhase::Focus => (
            "Focus done".into(),
            if next.is_some_and(|n| n.phase == PomodoroPhase::LongBreak) {
                "Time for a long break.".into()
            } else {
                "Time for a short break.".into()
            },
        ),
        PomodoroPhase::ShortBreak => (
            "Break over".into(),
            format!(
                "Focus {} of {} starts now.",
                next.map_or(1, |n| n.session),
                settings.sessions
            ),
        ),
        PomodoroPhase::LongBreak => (
            "Pomodoro cycle done".into(),
            "Start again when you're ready.".into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Arc;

    const MIN: i64 = 60_000;
    const HOUR: i64 = 60 * MIN;

    /// 9 Dec 2026, 10:00 at UTC+7.
    fn ten_am() -> i64 {
        FixedOffset::east_opt(7 * 3600)
            .unwrap()
            .with_ymd_and_hms(2026, 12, 9, 10, 0, 0)
            .unwrap()
            .timestamp_millis()
    }

    struct Fixture {
        dir: PathBuf,
        time: Arc<AtomicI64>,
    }

    impl Fixture {
        fn new() -> Fixture {
            let dir = std::env::temp_dir().join(format!("dysklink-notch-{}", uuid::Uuid::new_v4()));
            Fixture {
                dir,
                time: Arc::new(AtomicI64::new(ten_am())),
            }
        }

        fn notch(&self) -> Notch {
            let time = self.time.clone();
            Notch::with(
                &self.dir,
                Box::new(move || time.load(Ordering::SeqCst)),
                Box::new(FixedOffset::east_opt(7 * 3600).unwrap()),
            )
        }

        fn pass(&self, ms: i64) {
            self.time.fetch_add(ms, Ordering::SeqCst);
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn todos_follow_the_macs_rules() {
        let f = Fixture::new();
        let notch = f.notch();
        assert!(!notch.add_todo("  \n  "));
        assert!(notch.add_todo("  Buy milk\nand eggs"));
        let long = "x".repeat(200);
        assert!(notch.add_todo(&long));
        let tools = notch.tools();
        assert_eq!(tools.todos.items[0].title, "Buy milk");
        assert_eq!(tools.todos.items[1].title.chars().count(), MAX_TITLE);
        for n in 2..MAX_TODOS {
            assert!(notch.add_todo(&format!("Task {n}")));
        }
        assert!(!notch.add_todo("One too many"), "50 at most");

        let first = notch.tools().todos.items[0].id.clone();
        assert!(notch.toggle_todo(&first));
        let state = notch.state();
        assert_eq!(state.todos.len(), MAX_TODOS);
        assert!(state.todos.last().unwrap().done, "done tasks come last");
        assert!(!notch.rename_todo(&first, "   "));
        assert!(notch.rename_todo(&first, "Buy oat milk"));

        // The next day, the task done yesterday is gone; open ones stay.
        f.pass(24 * HOUR);
        assert!(notch.tick().changed);
        let tools = notch.tools();
        assert_eq!(tools.todos.items.len(), MAX_TODOS - 1);
        assert!(tools.todos.items.iter().all(|i| i.id != first));
    }

    #[test]
    fn files_are_the_same_as_1x() {
        let f = Fixture::new();
        std::fs::create_dir_all(&f.dir).unwrap();
        // Written by DyskLink 1.x (kotlinx.serialization with defaults), with an unknown key.
        std::fs::write(
            f.dir.join(TODO_FILE),
            format!(
                r#"{{"items":[{{"id":"a","title":"Old","createdAt":1,"doneAt":null}},{{"id":"b","title":"Done","createdAt":1,"doneAt":{}}}],"extra":1}}"#,
                ten_am() - HOUR
            ),
        )
        .unwrap();
        std::fs::write(
            f.dir.join(WATER_FILE),
            format!(
                r#"{{"settings":{{"goalMl":2500,"glassMl":333,"remindEveryMinutes":60,"reminds":true,"fromHour":8,"toHour":21}},"entries":[{{"at":{},"ml":250}}],"lastReminder":null}}"#,
                ten_am() - HOUR
            ),
        )
        .unwrap();
        std::fs::write(
            f.dir.join(POMODORO_FILE),
            r#"{"settings":{"focusMinutes":50,"shortBreakMinutes":5,"longBreakMinutes":15,"sessions":4},"state":{"phase":"ShortBreak","session":2,"endsAt":null,"pausedRemaining":60000}}"#,
        )
        .unwrap();
        std::fs::write(f.dir.join(NOTE_FILE), r#"{"text":"Hello","time":5}"#).unwrap();
        let notch = f.notch();
        let tools = notch.tools();
        assert_eq!(tools.todos.items.len(), 2);
        assert_eq!(tools.water.settings.goal_ml, 2500);
        assert_eq!(tools.water.settings.glass_ml, 250, "not one of the choices");
        assert_eq!(tools.pomodoro.settings.focus_minutes, 50);
        assert_eq!(tools.pomodoro.state.phase, PomodoroPhase::ShortBreak);
        assert_eq!(tools.note.as_deref(), Some("Hello"));
        let state = notch.state();
        assert_eq!(state.water.total_ml, 250);
        assert_eq!(state.focus.phase, "shortBreak");
        assert_eq!(state.focus.remaining_ms, 60_000);
        assert_eq!(state.note_time, Some(5));

        // Saved the way 1.x reads it.
        assert!(notch.drink());
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(f.dir.join(WATER_FILE)).unwrap()).unwrap();
        assert_eq!(saved["settings"]["remindEveryMinutes"], 60);
        assert_eq!(saved["entries"][1]["ml"], 250);
        assert!(saved["lastReminder"].is_null());
        assert!(notch.toggle_pomodoro());
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(f.dir.join(POMODORO_FILE)).unwrap()).unwrap();
        assert_eq!(saved["state"]["phase"], "ShortBreak");
        assert!(saved["state"]["endsAt"].is_i64());

        // A broken file starts over.
        std::fs::write(f.dir.join(TODO_FILE), "{not json").unwrap();
        assert!(f.notch().tools().todos.items.is_empty());
        // Everything is kept across a restart.
        assert_eq!(f.notch().tools().water.entries.len(), 2);
    }

    #[test]
    fn water_reminds_between_the_hours_until_the_goal() {
        let f = Fixture::new();
        let notch = f.notch();
        assert!(!notch.tick().remind_water, "off by default");
        let mut settings = notch.tools().water.settings;
        settings.reminds = true;
        settings.goal_ml = 1000;
        assert!(notch.set_water(settings));
        // From 08:00 every hour: the 09:00 one is overdue at 10:00, so it comes now, once.
        assert!(notch.tick().remind_water);
        assert!(!notch.tick().remind_water);
        f.pass(HOUR - 2 * MIN);
        assert!(!notch.tick().remind_water);
        f.pass(2 * MIN);
        assert!(notch.tick().remind_water);
        // A drink moves the next one an hour on.
        f.pass(30 * MIN);
        assert!(notch.drink());
        f.pass(45 * MIN);
        assert!(!notch.tick().remind_water);
        f.pass(15 * MIN);
        assert!(notch.tick().remind_water);
        // The goal reached: no more today.
        for _ in 0..3 {
            notch.drink();
        }
        assert_eq!(notch.state().water.total_ml, 1000);
        f.pass(3 * HOUR);
        assert!(!notch.tick().remind_water);
        // Undo takes back today's last glass.
        assert!(notch.undo_drink());
        assert_eq!(notch.state().water.total_ml, 750);
        // None at night: 22:00 is past 21:00.
        f.pass(6 * HOUR);
        assert!(!notch.tick().remind_water);
        let tools = notch.tools();
        let next = tools
            .water
            .next_reminder(notch.now(), notch.calendar())
            .unwrap();
        assert_eq!(next, ten_am() + 23 * HOUR, "09:00 tomorrow");
        assert_eq!(tools.water.week(notch.now(), notch.calendar()).len(), 7);
        assert_eq!(
            tools.water.week(notch.now(), notch.calendar())[6],
            ("Wed", 750)
        );
    }

    #[test]
    fn pomodoro_runs_the_cycle_and_catches_up() {
        let f = Fixture::new();
        let notch = f.notch();
        assert_eq!(notch.tray_text(), None);
        assert!(notch.toggle_pomodoro());
        assert_eq!(notch.tray_text().unwrap(), "Focus 1/4: 25:00");
        f.pass(10 * MIN);
        assert!(notch.toggle_pomodoro());
        assert_eq!(notch.tray_text().unwrap(), "Focus 1/4: 15:00 (paused)");
        f.pass(HOUR);
        assert_eq!(notch.tick().finished, None, "a paused one doesn't move");
        notch.toggle_pomodoro();
        f.pass(15 * MIN);
        let tick = notch.tick();
        assert_eq!(tick.finished, Some(PomodoroPhase::Focus));
        let next = tick.next.unwrap();
        assert_eq!(next.phase, PomodoroPhase::ShortBreak);
        let settings = notch.tools().pomodoro.settings;
        assert_eq!(
            finished_text(PomodoroPhase::Focus, Some(&next), &settings).1,
            "Time for a short break."
        );
        // Asleep through the break and most of focus 2: it catches up from when each step ended.
        f.pass(5 * MIN + 20 * MIN);
        let tick = notch.tick();
        assert_eq!(tick.finished, Some(PomodoroPhase::ShortBreak));
        let state = notch.state();
        assert_eq!(
            (state.focus.phase.as_str(), state.focus.session),
            ("focus", 2)
        );
        assert_eq!(state.focus.remaining_ms, 5 * MIN);
        // Skip moves on; on the last round it goes to the long break, and the cycle ends after it.
        for _ in 0..5 {
            notch.skip_pomodoro();
        }
        assert_eq!(notch.tools().pomodoro.state.phase, PomodoroPhase::LongBreak);
        f.pass(15 * MIN);
        assert_eq!(notch.tick().finished, Some(PomodoroPhase::LongBreak));
        assert!(!notch.tools().pomodoro.state.is_started());
        assert_eq!(clock(3_900_000), "1:05:00");
        assert_eq!(clock(1), "00:01");
    }

    #[test]
    fn phone_actions() {
        let f = Fixture::new();
        let notch = f.notch();
        let act = |kind: &str, id: Option<&str>, text: Option<&str>| {
            notch.apply(&NotchAction {
                kind: kind.into(),
                id: id.map(Into::into),
                text: text.map(Into::into),
            })
        };
        assert!(act("todo.add", None, Some("From the phone")));
        assert!(!act("todo.add", None, None));
        let id = notch.state().todos[0].id.clone();
        assert!(act("todo.toggle", Some(&id), None));
        assert!(!act("todo.toggle", None, None));
        assert!(!act("todo.toggle", Some(&"x".repeat(65)), None));
        assert!(act("todo.rename", Some(&id), Some("Renamed")));
        assert_eq!(notch.state().todos[0].title, "Renamed");
        assert!(act("water.drink", None, None));
        assert!(act("water.undo", None, None));
        assert!(!act("water.undo", None, None), "nothing left to undo");
        assert!(act("focus.toggle", None, None));
        assert!(notch.state().focus.running);
        assert!(act("focus.reset", None, None));
        assert!(act("note.set", None, Some(&"n".repeat(5000))));
        assert_eq!(notch.state().note.unwrap().chars().count(), MAX_NOTE);
        assert!(act("note.set", None, Some("")));
        assert_eq!(notch.state().note, None);
        assert!(act("todo.delete", Some(&id), None));
        assert!(!act("todo.delete", Some(&id), None));
        assert!(!act("music.play", None, None));
    }

    #[test]
    fn amounts() {
        assert_eq!(amount(750), "750 ml");
        assert_eq!(amount(2000), "2 L");
        assert_eq!(amount(1500), "1.5 L");
        assert_eq!(amount(1250), "1.25 L");
    }
}
