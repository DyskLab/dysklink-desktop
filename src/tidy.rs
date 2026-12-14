//! Tidying windows: where a window goes for each layout, a grid for all of them, and saved layouts that put the same
//! apps back. Finding and moving the windows is in `winctl.rs`; the page is in `app/tidyui.rs`.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn centre(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    pub fn contains(&self, point: (i32, i32)) -> bool {
        point.0 >= self.x && point.0 < self.x + self.w && point.1 >= self.y && point.1 < self.y + self.h
    }
}

/// An open window.
#[derive(Clone, Debug, PartialEq)]
pub struct Win {
    /// What the system calls it: a handle on Windows, the X11 id on Linux.
    pub id: String,
    pub title: String,
    /// The program: its file name without `.exe` on Windows, the window class on X11.
    pub app: String,
    pub rect: Rect,
}

/// `wmctrl -lGx`: `0x03a00007  0 100 50 800 600 code.Code  host Title words`. Windows on every desktop (docks and the
/// desktop itself, whose desktop is -1) and the ones with no title are left out.
pub fn parse_wmctrl_list(text: &str) -> Vec<Win> {
    text.lines()
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            let id = f.next()?;
            let desktop: i32 = f.next()?.parse().ok()?;
            let nums: Vec<i32> = (0..4).map(|_| f.next()?.parse().ok()).collect::<Option<_>>()?;
            let class = f.next()?;
            let _host = f.next()?;
            let title = f.collect::<Vec<_>>().join(" ");
            (desktop >= 0 && !title.is_empty() && nums[2] > 0 && nums[3] > 0).then(|| Win {
                id: id.to_string(),
                title,
                app: class.rsplit('.').next().unwrap_or(class).to_string(),
                rect: Rect::new(nums[0], nums[1], nums[2], nums[3]),
            })
        })
        .collect()
}

/// `wmctrl -d`: the work area (without panels) of the current desktop, from `WA: 0,27 1920x1053`.
pub fn parse_wmctrl_area(text: &str) -> Option<Rect> {
    let line = text.lines().find(|l| l.split_whitespace().nth(1) == Some("*"))?;
    let rest = line.split("WA:").nth(1)?.split_whitespace().collect::<Vec<_>>();
    let (x, y) = rest.first()?.split_once(',')?;
    let (w, h) = rest.get(1)?.split_once('x')?;
    Some(Rect::new(x.parse().ok()?, y.parse().ok()?, w.parse().ok()?, h.parse().ok()?))
}

/// The places a window can be sent, with the ids the page uses.
pub const LAYOUTS: [(&str, &str); 15] = [
    ("left", "Left half"),
    ("right", "Right half"),
    ("top", "Top half"),
    ("bottom", "Bottom half"),
    ("full", "Fill the screen"),
    ("tl", "Top left"),
    ("tr", "Top right"),
    ("bl", "Bottom left"),
    ("br", "Bottom right"),
    ("center", "Centre"),
    ("third1", "First third"),
    ("third2", "Middle third"),
    ("third3", "Last third"),
    ("two-left", "Left two thirds"),
    ("two-right", "Right two thirds"),
];

/// Where [layout] puts a window on a screen whose usable area is [area]. None for an id that isn't a layout.
pub fn place(layout: &str, area: Rect) -> Option<Rect> {
    let Rect { x, y, w, h } = area;
    let (half_w, half_h) = (w / 2, h / 2);
    let third = w / 3;
    Some(match layout {
        "left" => Rect::new(x, y, half_w, h),
        "right" => Rect::new(x + half_w, y, w - half_w, h),
        "top" => Rect::new(x, y, w, half_h),
        "bottom" => Rect::new(x, y + half_h, w, h - half_h),
        "tl" => Rect::new(x, y, half_w, half_h),
        "tr" => Rect::new(x + half_w, y, w - half_w, half_h),
        "bl" => Rect::new(x, y + half_h, half_w, h - half_h),
        "br" => Rect::new(x + half_w, y + half_h, w - half_w, h - half_h),
        "third1" => Rect::new(x, y, third, h),
        "third2" => Rect::new(x + third, y, third, h),
        "third3" => Rect::new(x + 2 * third, y, w - 2 * third, h),
        "two-left" => Rect::new(x, y, 2 * third, h),
        "two-right" => Rect::new(x + third, y, w - third, h),
        "full" => area,
        "center" => Rect::new(x + w / 5, y + h / 5, w - 2 * (w / 5), h - 2 * (h / 5)),
        _ => return None,
    })
}

/// [count] windows in rows and columns that fill [area]; a short last row has wider windows.
pub fn grid(count: usize, area: Rect) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let columns = (count as f64).sqrt().ceil() as usize;
    let rows = count.div_ceil(columns);
    let mut out = Vec::with_capacity(count);
    for row in 0..rows {
        let in_row = columns.min(count - row * columns);
        let top = area.y + (area.h * row as i32) / rows as i32;
        let bottom = area.y + (area.h * (row as i32 + 1)) / rows as i32;
        for column in 0..in_row {
            let left = area.x + (area.w * column as i32) / in_row as i32;
            let right = area.x + (area.w * (column as i32 + 1)) / in_row as i32;
            out.push(Rect::new(left, top, right - left, bottom - top));
        }
    }
    out
}

/// The index of the display a window is mostly on (where its centre is), or the first.
pub fn display_of(window: Rect, displays: &[Rect]) -> usize {
    let centre = window.centre();
    displays.iter().position(|d| d.contains(centre)).unwrap_or(0)
}

/// One window of a saved layout: which app, and where on its display as fractions of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    pub app: String,
    pub display: usize,
    pub fx: f32,
    pub fy: f32,
    pub fw: f32,
    pub fh: f32,
}

impl SavedWindow {
    pub fn of(app: &str, window: Rect, displays: &[Rect]) -> Option<SavedWindow> {
        let display = display_of(window, displays);
        let d = displays.get(display)?;
        (d.w > 0 && d.h > 0).then(|| SavedWindow {
            app: app.to_string(),
            display,
            fx: (window.x - d.x) as f32 / d.w as f32,
            fy: (window.y - d.y) as f32 / d.h as f32,
            fw: window.w as f32 / d.w as f32,
            fh: window.h as f32 / d.h as f32,
        })
    }

    /// Where it goes now. A display that is gone falls back to the first one.
    pub fn rect(&self, displays: &[Rect]) -> Option<Rect> {
        let d = displays.get(self.display).or(displays.first())?;
        Some(Rect::new(
            d.x + (self.fx * d.w as f32).round() as i32,
            d.y + (self.fy * d.h as f32).round() as i32,
            ((self.fw * d.w as f32).round() as i32).max(120),
            ((self.fh * d.h as f32).round() as i32).max(80),
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedLayout {
    pub name: String,
    pub windows: Vec<SavedWindow>,
}

/// The saved layouts, kept in a file of their own.
pub struct Saved {
    path: Option<PathBuf>,
    pub layouts: Vec<SavedLayout>,
}

impl Saved {
    pub fn load(dir: &std::path::Path) -> Saved {
        let path = dir.join("layouts.json");
        let layouts = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Saved { path: Some(path), layouts }
    }

    pub fn in_memory() -> Saved {
        Saved { path: None, layouts: Vec::new() }
    }

    /// Keeps [windows] as [name], replacing a layout of the same name (case aside).
    pub fn add(&mut self, name: &str, windows: Vec<SavedWindow>) -> bool {
        let name = name.trim();
        if name.is_empty() || windows.is_empty() {
            return false;
        }
        self.layouts.retain(|l| !l.name.eq_ignore_ascii_case(name));
        self.layouts.push(SavedLayout { name: name.to_string(), windows });
        self.save();
        true
    }

    pub fn remove(&mut self, name: &str) {
        self.layouts.retain(|l| l.name != name);
        self.save();
    }

    pub fn get(&self, name: &str) -> Option<&SavedLayout> {
        self.layouts.iter().find(|l| l.name == name)
    }

    fn save(&self) {
        if let (Some(path), Ok(json)) = (&self.path, serde_json::to_vec_pretty(&self.layouts)) {
            let _ = crate::commands::write_private(path, &json);
        }
    }
}

/// For each saved window, the index of an open window of the same app that no earlier one took.
pub fn match_windows(saved: &[SavedWindow], open_apps: &[String]) -> Vec<Option<usize>> {
    let mut taken = vec![false; open_apps.len()];
    saved
        .iter()
        .map(|s| {
            let found = (0..open_apps.len()).find(|&i| !taken[i] && open_apps[i].eq_ignore_ascii_case(&s.app));
            if let Some(i) = found {
                taken[i] = true;
            }
            found
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect { x: 0, y: 0, w: 1920, h: 1080 };

    #[test]
    fn halves_and_quarters_fill_the_area() {
        assert_eq!(place("left", SCREEN), Some(Rect::new(0, 0, 960, 1080)));
        assert_eq!(place("right", SCREEN), Some(Rect::new(960, 0, 960, 1080)));
        assert_eq!(place("br", SCREEN), Some(Rect::new(960, 540, 960, 540)));
        assert_eq!(place("full", SCREEN), Some(SCREEN));
        assert_eq!(place("nope", SCREEN), None);
    }

    #[test]
    fn thirds_cover_the_width_even_when_it_does_not_divide() {
        let area = Rect::new(100, 20, 1000, 500);
        let (a, b, c) = (place("third1", area).unwrap(), place("third2", area).unwrap(), place("third3", area).unwrap());
        assert_eq!(a.x + a.w, b.x);
        assert_eq!(b.x + b.w, c.x);
        assert_eq!(c.x + c.w, 1100);
        assert_eq!(place("two-left", area).unwrap().w, 666);
    }

    #[test]
    fn wmctrl_output_is_read() {
        let list = "0x01e00003 -1 0 0 1920 1080 desktop.Plasma host Desktop\n\
                    0x03a00007  0 100 50 800 600 code.Code  host main.rs - dysklink - Visual Studio Code\n\
                    0x04000003  1 0 0 100 100 foo.Foo host \n";
        let wins = parse_wmctrl_list(list);
        assert_eq!(wins.len(), 1);
        assert_eq!(wins[0].app, "Code");
        assert_eq!(wins[0].title, "main.rs - dysklink - Visual Studio Code");
        assert_eq!(wins[0].rect, Rect::new(100, 50, 800, 600));
        let desktops = "0  - DG: 1920x1080  VP: 0,0  WA: 0,0 1920x1080  One\n1  * DG: 1920x1080  VP: 0,0  WA: 0,27 1920x1053  Two\n";
        assert_eq!(parse_wmctrl_area(desktops), Some(Rect::new(0, 27, 1920, 1053)));
        assert_eq!(parse_wmctrl_area("nothing"), None);
    }

    #[test]
    fn every_layout_has_a_place() {
        for (id, _) in LAYOUTS {
            let r = place(id, SCREEN).unwrap();
            assert!(r.w > 0 && r.h > 0 && r.x >= 0 && r.x + r.w <= 1920 && r.y + r.h <= 1080, "{id}");
        }
    }

    #[test]
    fn the_grid_fills_the_area_without_overlap() {
        assert!(grid(0, SCREEN).is_empty());
        assert_eq!(grid(1, SCREEN), vec![SCREEN]);
        for n in 2..=9 {
            let cells = grid(n, SCREEN);
            assert_eq!(cells.len(), n);
            let area: i64 = cells.iter().map(|c| c.w as i64 * c.h as i64).sum();
            assert_eq!(area, 1920 * 1080, "{n}");
        }
        // Three windows: two on top, one wide below.
        assert_eq!(grid(3, SCREEN)[2], Rect::new(0, 540, 1920, 540));
    }

    #[test]
    fn a_saved_layout_scales_to_another_display() {
        let big = [Rect::new(0, 0, 1920, 1080)];
        let saved = SavedWindow::of("firefox", Rect::new(960, 0, 960, 1080), &big).unwrap();
        let small = [Rect::new(0, 0, 1280, 720)];
        assert_eq!(saved.rect(&small), Some(Rect::new(640, 0, 640, 720)));
    }

    #[test]
    fn windows_are_assigned_to_the_display_they_are_on() {
        let displays = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1280, 1024)];
        assert_eq!(display_of(Rect::new(2000, 100, 800, 600), &displays), 1);
        assert_eq!(display_of(Rect::new(-5000, 0, 100, 100), &displays), 0);
    }

    #[test]
    fn saved_layouts_are_kept_and_replaced_by_name() {
        let dir = std::env::temp_dir().join(format!("dysk-tidy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let w = SavedWindow::of("code", Rect::new(0, 0, 960, 1080), &[SCREEN]).unwrap();
        let mut saved = Saved::load(&dir);
        assert!(saved.add("Work", vec![w.clone()]));
        assert!(!saved.add("  ", vec![w.clone()]));
        assert!(saved.add("work", vec![w]));
        assert_eq!(Saved::load(&dir).layouts.len(), 1);
        saved.remove("work");
        assert!(Saved::load(&dir).layouts.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_windows_of_one_app_are_matched_in_turn() {
        let w = |app: &str| SavedWindow { app: app.into(), display: 0, fx: 0.0, fy: 0.0, fw: 0.5, fh: 1.0 };
        let open = vec!["Code".to_string(), "firefox".to_string(), "code".to_string()];
        assert_eq!(match_windows(&[w("code"), w("code"), w("code"), w("slack")], &open), vec![Some(0), Some(2), None, None]);
    }
}
