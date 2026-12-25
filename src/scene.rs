//! The picture shown while `reclaim` works: a little monster eating its way through a heap of
//! junk, under a big running count. Pure drawing; [`crate::progress`] puts it on the screen.
//!
//! Pictures are pixels, two to a character cell, drawn with half blocks. Those are one column wide
//! in every font, unlike emoji. Colors are from the 256-color palette, which every terminal has.

use crate::format;
use crate::progress::Stage;
use std::time::Duration;

/// Everything a frame shows.
pub struct View {
    pub stage: Stage,
    pub step: usize,
    pub steps: usize,
    pub done: usize,
    pub total: Option<usize>,
    /// The big number: bytes for [`Stage::Weigh`] and [`Stage::Delete`], otherwise a count.
    pub tally: u64,
    pub path: String,
    /// How long `path` has been worked on, once that is unusually long.
    pub waiting: Option<Duration>,
    pub elapsed: Duration,
}

struct Look {
    title: &'static str,
    /// What the big number counts.
    label: &'static str,
    /// What `done` and `total` count.
    items: &'static str,
    junk: [u8; 5],
    quips: &'static [&'static str],
}

fn look(stage: Stage) -> Look {
    match stage {
        Stage::Caches => Look {
            title: "Checking the usual suspects",
            label: "tool caches found",
            items: "caches",
            junk: [208, 214, 172, 180, 215],
            quips: &["Xcode, npm, uv, Go: empty your pockets."],
        },
        Stage::Repos => Look {
            title: "Hunting for git repos",
            label: "git repos found",
            items: "repos",
            junk: [75, 69, 111, 63, 147],
            quips: &[
                "Side projects do not count as clutter. Officially.",
                "Looking behind every folder.",
                "Somewhere out there is a worktree nobody remembers.",
            ],
        },
        Stage::Ignored => Look {
            title: "Asking git what is disposable",
            label: "throwaway folders found",
            items: "repos asked",
            junk: [176, 170, 212, 133, 219],
            quips: &[
                "Reading every .gitignore like a confession.",
                "Your repos already know what they would throw away.",
                "Big repos take a moment to think about it.",
                "node_modules: the densest matter in the known universe.",
            ],
        },
        Stage::Safety => Look {
            title: "Making sure it is safe",
            label: "folders passed every check",
            items: "folders checked",
            junk: [221, 185, 228, 179, 143],
            quips: &[
                "Spotted a .env in there? Then it is off the menu.",
                "Uncommitted work? Then nobody touches that repo.",
                "Asking politely whether anyone is still using this.",
                "Measure twice, rm once.",
                "The monster is hungry. The monster is also careful.",
            ],
        },
        Stage::Weigh => Look {
            title: "Weighing the junk",
            label: "reclaimable so far",
            items: "folders weighed",
            junk: [203, 214, 75, 176, 221],
            quips: &[
                "It is not hoarding if it is in a cache. Except it is.",
                "Every build you ever ran left you a little something.",
                "One left-pad at a time.",
                "The scale has asked for a break.",
                "DerivedData: derived from what, exactly?",
            ],
        },
        Stage::Delete => Look {
            title: "Taking out the trash",
            label: "freed so far",
            items: "folders gone",
            junk: [203, 167, 210, 124, 217],
            quips: &[
                "Nom.",
                "Each folder gets one last safety check before it goes.",
                "Somewhere, a fan just spun down.",
                "The next build will be slower. The next save will not.",
            ],
        },
    }
}

const MONSTER_OPEN: [&str; 8] = [
    "..GGGGGG..",
    ".GGGGWWWG.",
    "GGGGGWKKGG",
    "GGGGGGGGGG",
    "GGGWRWRWRW",
    "GGGRRRRRRR",
    ".GGGGGGGG.",
    "..F....F..",
];
const MONSTER_CLOSED: [&str; 8] = [
    "..GGGGGG..",
    ".GGGGWWWG.",
    "GGGGGWKKGG",
    "GGGGGGGGGG",
    "GGGGGGGGGG",
    "GGGDDDDDDD",
    ".GGGGGGGG.",
    "...F..F...",
];
const MONSTER_WIDTH: usize = 10;
/// How far the front of the monster is ahead of the junk it has reached.
const MOUTH: usize = 7;

const WIDEST: usize = 76;
const SCENE_HEIGHT: usize = 10;
/// The colors that run through the big number. Readable on both dark and light backgrounds.
const SHIMMER: [u8; 12] = [39, 38, 44, 43, 42, 41, 42, 43, 44, 38, 39, 33];
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const FRAMES_PER_QUIP: u64 = 75;
const FLOPPY_DISK: u64 = 1_474_560;

/// The animation. Holds what has to move smoothly from one frame to the next.
pub struct Scene {
    color: bool,
    tick: u64,
    stage: Option<Stage>,
    /// The big number as displayed, which runs after the real one.
    shown: f64,
    /// Likewise the position of the monster.
    position: f64,
}

impl Scene {
    pub fn new() -> Self {
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
        Self {
            color: !no_color,
            tick: u64::from(std::process::id()) * FRAMES_PER_QUIP,
            stage: None,
            shown: 0.0,
            position: 0.0,
        }
    }

    /// The next frame, as lines no wider than `columns`.
    pub fn frame(&mut self, view: &View, columns: usize, rows: usize) -> Vec<String> {
        self.tick += 1;
        if self.stage != Some(view.stage) {
            self.stage = Some(view.stage);
            self.shown = 0.0;
            self.position = 0.0;
        }
        let gap = view.tally as f64 - self.shown;
        self.shown = if gap.abs() < 1.0 {
            view.tally as f64
        } else {
            self.shown + gap * 0.3
        };

        let width = columns.saturating_sub(1).min(WIDEST);
        if width < 56 || rows < 16 {
            return self.small_frame(view, width);
        }

        let look = look(view.stage);
        let mut lines = vec![String::new()];

        let mut facts = vec![(Style::Bold, look.label.to_string())];
        if let Some(total) = view.total {
            facts.push((Style::Dim, of_total(view.done, total, look.items)));
        }
        if counts_bytes(view.stage) {
            facts.extend(floppies(self.shown as u64));
        }
        lines.extend(self.big_number(&self.number(view.stage), &facts, width));
        lines.push(String::new());
        lines.extend(self.scene(view, &look, width));
        lines.push(self.status(view, &look, width));
        lines.push(self.path(view, width));

        let quip = look.quips[(self.tick / FRAMES_PER_QUIP) as usize % look.quips.len()];
        let mut line = Line::new(width, self.color);
        line.push(Style::Dim, &format!("  {quip}"));
        lines.push(line.finish());
        lines
    }

    /// For a terminal without room for the picture.
    fn small_frame(&self, view: &View, width: usize) -> Vec<String> {
        let look = look(view.stage);
        let mut line = Line::new(width, self.color);
        line.push(Style::Color(41), self.spinner());
        line.push(Style::Bold, &format!(" {}", look.title));
        if let Some(percent) = percent(view) {
            line.push(Style::Plain, &format!("  {percent}%"));
        }
        let number = self.number(view.stage);
        line.push(Style::Dim, &format!("  {number} {}", look.label));
        vec![line.finish(), self.path(view, width)]
    }

    /// What is left on the screen after the report.
    pub fn finale(
        &self,
        deleted: bool,
        folders: usize,
        bytes: u64,
        elapsed: Duration,
        columns: usize,
    ) -> Vec<String> {
        let width = columns.saturating_sub(1);
        let label = if deleted { "freed" } else { "ready to reclaim" };
        let detail = format!(
            "{} {} in {}",
            format::count(folders as u64),
            if folders == 1 { "folder" } else { "folders" },
            format::clock(elapsed)
        );
        let number = format::bytes(bytes);
        if width < 56 {
            let mut line = Line::new(width, self.color);
            line.push(Style::Bold, &format!("{number} {label}"));
            let mut second = Line::new(width, self.color);
            second.push(Style::Dim, &detail);
            return vec![line.finish(), second.finish()];
        }

        let mut canvas = Canvas::new(MONSTER_WIDTH + 3 + number_width(&number), 8);
        canvas.sprite(&MONSTER_CLOSED, 0, 0, self.color);
        self.draw_number(&mut canvas, &number, MONSTER_WIDTH + 3, 1);
        let mut facts = vec![(Style::Bold, label.to_string()), (Style::Dim, detail)];
        facts.extend(floppies(bytes));
        // What does not fit beside the number goes below it.
        let room = width.saturating_sub(2 + canvas.width + 3);
        let fits = facts.iter().take_while(|(_, text)| text.len() <= room);
        let below = facts.split_off(fits.count());
        let mut lines = self.beside(&canvas, &facts, width);
        lines.extend(below.iter().map(|(style, text)| {
            let mut line = Line::new(width, self.color);
            line.push(*style, &format!("  {text}"));
            line.finish()
        }));
        lines
    }

    fn number(&self, stage: Stage) -> String {
        let shown = self.shown as u64;
        if counts_bytes(stage) {
            format::bytes(shown)
        } else {
            format::count(shown)
        }
    }

    fn spinner(&self) -> &'static str {
        SPINNER[self.tick as usize % SPINNER.len()]
    }

    fn big_number(&self, number: &str, facts: &[(Style, String)], width: usize) -> Vec<String> {
        let mut canvas = Canvas::new(number_width(number), 6);
        self.draw_number(&mut canvas, number, 0, 0);
        self.beside(&canvas, facts, width)
    }

    /// A canvas with a line of text to the right of each row.
    fn beside(&self, canvas: &Canvas, facts: &[(Style, String)], width: usize) -> Vec<String> {
        (0..canvas.height / 2)
            .map(|row| {
                let mut line = Line::new(width, self.color);
                line.push(Style::Plain, "  ");
                canvas.draw_row(row, &mut line);
                if let Some((style, text)) = facts.get(row) {
                    line.push(*style, &format!("   {text}"));
                }
                line.finish()
            })
            .collect()
    }

    fn draw_number(&self, canvas: &mut Canvas, number: &str, left: usize, top: usize) {
        let mut x = left;
        for c in number.chars() {
            let glyph = glyph(c);
            for (y, row) in glyph.iter().enumerate() {
                for (dx, pixel) in row.bytes().enumerate() {
                    if pixel == b'#' {
                        let shade = (x + dx + y + self.tick as usize) / 3 % SHIMMER.len();
                        canvas.set(x + dx, top + y, SHIMMER[shade]);
                    }
                }
            }
            x += glyph[0].len() + 1;
        }
    }

    fn scene(&mut self, view: &View, look: &Look, width: usize) -> Vec<String> {
        let width = width - 2;
        let mut canvas = Canvas::new(width, SCENE_HEIGHT);
        let ground = SCENE_HEIGHT - 1;
        for x in 0..width {
            canvas.set(x, ground, 240);
        }

        // With a known end the monster crosses the heap as the work gets done. Without one it runs
        // in place while the heap comes to it.
        let room = (width - MONSTER_WIDTH) as f64;
        let (target, scrolled) = match fraction(view) {
            Some(fraction) => (room * fraction, 0),
            None => (room * 0.25, self.tick as usize / 2),
        };
        self.position += (target - self.position) * 0.2;
        let monster = (self.position.round() as usize).min(width - MONSTER_WIDTH);

        let seed = view.stage as usize * 1000;
        for x in monster + MOUTH..width {
            let stack = (x + scrolled) / 3;
            let height = scramble(seed + stack) % 8;
            for level in 0..height {
                let block = scramble(seed + stack * 31 + level / 2 * 7 + 1);
                let color = look.junk[block % look.junk.len()];
                canvas.set(x, ground - 1 - level, color);
            }
        }

        // Clear the junk under the sprite's transparent corners, so its outline stays readable.
        for y in 1..ground {
            for x in monster + MOUTH..monster + MONSTER_WIDTH + usize::from(!self.color) {
                canvas.clear(x, y);
            }
        }
        let chewing = self.tick / 3 % 2 == 0;
        let sprite = if chewing {
            &MONSTER_OPEN
        } else {
            &MONSTER_CLOSED
        };
        canvas.sprite(sprite, monster, 1, self.color);

        // Crumbs fly back over its head.
        for crumb in 0..3 {
            let age = (self.tick as usize + crumb * 4) % 12;
            let color = look.junk[(self.tick as usize / 12 + crumb) % look.junk.len()];
            let height = [4, 2, 1, 0, 0, 0, 1, 2, 4, 6, 7, 8][age];
            let x = (monster + MONSTER_WIDTH).checked_sub(age + crumb);
            if let Some(x) = x.filter(|x| canvas.is_clear(*x, height)) {
                canvas.set(x, height, color);
            }
        }

        (0..SCENE_HEIGHT / 2)
            .map(|row| {
                let mut line = Line::new(width + 2, self.color);
                line.push(Style::Plain, "  ");
                canvas.draw_row(row, &mut line);
                line.finish()
            })
            .collect()
    }

    fn status(&self, view: &View, look: &Look, width: usize) -> String {
        let mut line = Line::new(width, self.color);
        line.push(Style::Plain, "  ");
        line.push(Style::Color(41), self.spinner());
        line.push(Style::Bold, &format!(" {}", look.title));
        if let Some(percent) = percent(view) {
            line.push(Style::Plain, &format!("  {percent}%"));
        }
        let elapsed = format::clock(view.elapsed);
        let right = format!("step {} of {}  {elapsed}", view.step, view.steps);
        line.pad_to(width.saturating_sub(right.len()));
        line.push(Style::Dim, &right);
        line.finish()
    }

    fn path(&self, view: &View, width: usize) -> String {
        let note = match view.waiting {
            Some(waiting) => format!("  slow one, {}s", waiting.as_secs()),
            None => String::new(),
        };
        let mut line = Line::new(width, self.color);
        let room = width.saturating_sub(4 + note.len());
        line.push(Style::Dim, &format!("  {}", shorten(&view.path, room)));
        line.push(Style::Color(214), &note);
        line.finish()
    }
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

fn counts_bytes(stage: Stage) -> bool {
    matches!(stage, Stage::Weigh | Stage::Delete)
}

fn fraction(view: &View) -> Option<f64> {
    let total = view.total.filter(|total| *total > 0)?;
    Some((view.done as f64 / total as f64).min(1.0))
}

fn percent(view: &View) -> Option<usize> {
    fraction(view).map(|fraction| (fraction * 100.0) as usize)
}

fn of_total(done: usize, total: usize, items: &str) -> String {
    let [done, total] = [done, total].map(|n| format::count(n as u64));
    format!("{done} of {total} {items}")
}

/// For anyone who has lost all sense of what a gigabyte is.
fn floppies(bytes: u64) -> Option<(Style, String)> {
    let disks = bytes / FLOPPY_DISK;
    (disks >= 100).then(|| {
        let text = format!("that is {} floppy disks", format::count(disks));
        (Style::Dim, text)
    })
}

/// Keep the end of a path, which is the part that tells folders apart. Control characters are
/// replaced: a folder name must not be able to send codes to the terminal. `room` is in columns,
/// and a line that wraps would garble the picture, so any character that might be two wide counts
/// as two.
fn shorten(path: &str, room: usize) -> String {
    let clean: Vec<char> = path
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    let columns = |c: &char| if *c < '\u{1100}' { 1 } else { 2 };
    if clean.iter().map(columns).sum::<usize>() <= room {
        return clean.into_iter().collect();
    }
    let mut left = room.saturating_sub(1);
    let fits = clean.iter().rev().take_while(|c| {
        let fits = columns(c) <= left;
        left = left.saturating_sub(columns(c));
        fits
    });
    let tail = &clean[clean.len() - fits.count()..];
    std::iter::once(&'…').chain(tail).collect()
}

/// A repeatable stand-in for a random number.
fn scramble(n: usize) -> usize {
    let mut n = (n as u32).wrapping_add(0x9e37_79b9);
    n = (n ^ (n >> 16)).wrapping_mul(0x85eb_ca6b);
    n = (n ^ (n >> 13)).wrapping_mul(0xc2b2_ae35);
    (n ^ (n >> 16)) as usize
}

fn number_width(number: &str) -> usize {
    let widths = number.chars().map(|c| glyph(c)[0].len() + 1);
    widths.sum::<usize>().saturating_sub(1)
}

#[rustfmt::skip]
fn glyph(c: char) -> [&'static str; 6] {
    match c {
        '0' => [".##.", "#..#", "#..#", "#..#", "#..#", ".##."],
        '1' => [".#.", "##.", ".#.", ".#.", ".#.", "###"],
        '2' => ["###.", "...#", "..#.", ".#..", "#...", "####"],
        '3' => ["###.", "...#", ".##.", "...#", "...#", "###."],
        '4' => ["#..#", "#..#", "####", "...#", "...#", "...#"],
        '5' => ["####", "#...", "###.", "...#", "...#", "###."],
        '6' => [".##.", "#...", "###.", "#..#", "#..#", ".##."],
        '7' => ["####", "...#", "..#.", "..#.", ".#..", ".#.."],
        '8' => [".##.", "#..#", ".##.", "#..#", "#..#", ".##."],
        '9' => [".##.", "#..#", "#..#", ".###", "...#", ".##."],
        '.' => [".", ".", ".", ".", ".", "#"],
        ',' => ["..", "..", "..", "..", ".#", "#."],
        'B' => ["###.", "#..#", "###.", "#..#", "#..#", "###."],
        'K' => ["#..#", "#.#.", "##..", "##..", "#.#.", "#..#"],
        'M' => ["#...#", "##.##", "#.#.#", "#...#", "#...#", "#...#"],
        'G' => [".###", "#...", "#...", "#.##", "#..#", ".###"],
        'T' => ["#####", "..#..", "..#..", "..#..", "..#..", "..#.."],
        _ => ["..", "..", "..", "..", "..", ".."],
    }
}

struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<Option<u8>>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![None; width * height],
        }
    }

    /// Pixels outside the canvas are dropped.
    fn put(&mut self, x: usize, y: usize, pixel: Option<u8>) {
        if x < self.width && y < self.height {
            self.pixels[y * self.width + x] = pixel;
        }
    }

    fn set(&mut self, x: usize, y: usize, color: u8) {
        self.put(x, y, Some(color));
    }

    fn clear(&mut self, x: usize, y: usize) {
        self.put(x, y, None);
    }

    fn is_clear(&self, x: usize, y: usize) -> bool {
        x < self.width && y < self.height && self.pixels[y * self.width + x].is_none()
    }

    /// Without color, the dark parts are left open, or eye and mouth would not show.
    fn sprite(&mut self, rows: &[&str], left: usize, top: usize, color: bool) {
        for (y, row) in rows.iter().enumerate() {
            for (x, pixel) in row.bytes().enumerate() {
                let shade = match pixel {
                    b'D' | b'K' | b'R' if !color => {
                        self.clear(left + x, top + y);
                        continue;
                    }
                    b'G' => 77,
                    b'D' => 22,
                    b'W' => 231,
                    b'K' => 16,
                    b'R' => 88,
                    b'F' => 214,
                    _ => continue,
                };
                self.set(left + x, top + y, shade);
            }
        }
    }

    /// Append the character row made of pixel rows `2 * row` and `2 * row + 1`.
    fn draw_row(&self, row: usize, line: &mut Line) {
        for x in 0..self.width {
            let top = self.pixels[2 * row * self.width + x];
            let bottom = self.pixels[(2 * row + 1) * self.width + x];
            match (top, bottom) {
                (None, None) => line.push(Style::Plain, " "),
                (Some(top), None) => line.push(Style::Color(top), "▀"),
                (None, Some(bottom)) => line.push(Style::Color(bottom), "▄"),
                (Some(top), Some(bottom)) if top == bottom => line.push(Style::Color(top), "█"),
                (Some(top), Some(bottom)) => line.push(Style::TwoColors(top, bottom), "▀"),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Plain,
    Bold,
    Dim,
    Color(u8),
    /// Text on a background.
    TwoColors(u8, u8),
}

/// A line of styled text that never gets wider than its limit.
struct Line {
    text: String,
    room: usize,
    width: usize,
    color: bool,
    style: Style,
}

impl Line {
    fn new(width: usize, color: bool) -> Self {
        Self {
            text: String::new(),
            room: width,
            width,
            color,
            style: Style::Plain,
        }
    }

    fn push(&mut self, style: Style, text: &str) {
        // Without color, two colors in one cell are just a full cell.
        let (style, text) = match style {
            Style::Color(_) if !self.color => (Style::Plain, text),
            Style::TwoColors(..) if !self.color => (Style::Plain, "█"),
            _ => (style, text),
        };
        if style != self.style {
            self.text.push_str("\x1b[0");
            match style {
                Style::Plain => {}
                Style::Bold => self.text.push_str(";1"),
                Style::Dim => self.text.push_str(";2"),
                Style::Color(color) => self.text.push_str(&format!(";38;5;{color}")),
                Style::TwoColors(text, background) => self
                    .text
                    .push_str(&format!(";38;5;{text};48;5;{background}")),
            }
            self.text.push('m');
            self.style = style;
        }
        for c in text.chars().take(self.room) {
            self.text.push(c);
            self.room -= 1;
        }
    }

    fn pad_to(&mut self, column: usize) {
        let padding = column.saturating_sub(self.width - self.room);
        self.push(Style::Plain, &" ".repeat(padding));
    }

    fn finish(mut self) -> String {
        self.push(Style::Plain, "");
        self.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAGES: [Stage; 6] = [
        Stage::Caches,
        Stage::Repos,
        Stage::Ignored,
        Stage::Safety,
        Stage::Weigh,
        Stage::Delete,
    ];

    fn view(stage: Stage, done: usize, total: Option<usize>) -> View {
        View {
            stage,
            step: 1,
            steps: 5,
            done,
            total,
            tally: u64::MAX / 2,
            path: format!("~/src/{}/evil\x1b[2J\nname", "long/".repeat(60)),
            waiting: Some(Duration::from_secs(12)),
            elapsed: Duration::from_secs(5000),
        }
    }

    /// The text without its styling codes, which are the only escape codes allowed.
    fn visible(line: &str) -> String {
        let mut out = String::new();
        let mut parts = line.split('\x1b');
        out.push_str(parts.next().unwrap());
        for part in parts {
            let (code, text) = part.split_once('m').expect("only styling codes");
            assert!(code.starts_with("[0"), "{code}");
            out.push_str(text);
        }
        assert!(!out.contains(char::is_control), "{out:?}");
        out
    }

    #[test]
    fn frames_fit_in_any_terminal() {
        for color in [true, false] {
            for (columns, rows) in [(1, 1), (20, 50), (57, 16), (80, 24), (300, 90)] {
                let mut scene = Scene::new();
                scene.color = color;
                for stage in STAGES {
                    // More done than there is must not push the monster off the edge.
                    for (done, total) in [(0, None), (0, Some(0)), (1, Some(3)), (9, Some(3))] {
                        for _ in 0..30 {
                            let lines = scene.frame(&view(stage, done, total), columns, rows);
                            assert!(lines.len() < rows || lines.len() == 2);
                            for line in &lines {
                                assert!(visible(line).chars().count() < columns.max(1) + 1);
                                assert!(color || !line.contains("38;5"));
                            }
                        }
                    }
                }
                for line in scene.finale(true, 1, u64::MAX, Duration::ZERO, columns) {
                    assert!(visible(&line).chars().count() <= columns);
                }
            }
        }
    }

    #[test]
    fn says_what_is_going_on() {
        let mut scene = Scene::new();
        let mut frame = |stage| {
            let mut view = view(stage, 50, Some(200));
            view.tally = if counts_bytes(stage) { 5 << 30 } else { 1855 };
            let lines = scene.frame(&view, 80, 24);
            lines.iter().map(|line| visible(line)).collect::<String>()
        };
        for stage in STAGES {
            let text = frame(stage);
            for expected in [look(stage).title, look(stage).label, "25%", "50 of 200"] {
                assert!(text.contains(expected), "{stage:?}: {expected}");
            }
            assert!(text.contains("slow one, 12s"));
        }
    }

    #[test]
    fn the_closing_picture_says_everything_at_any_width() {
        for columns in [57, 64, 80, 120] {
            let lines = Scene::new().finale(false, 2229, 318 << 30, Duration::ZERO, columns);
            let text: String = lines.iter().map(|line| visible(line)).collect();
            for expected in ["ready to reclaim", "2,229 folders in", "floppy disks"] {
                assert!(text.contains(expected), "{columns}: {text}");
            }
        }
    }

    #[test]
    fn long_paths_keep_their_end() {
        assert_eq!(shorten("~/src/app/target", 40), "~/src/app/target");
        assert_eq!(shorten("~/src/app/target", 8), "…/target");
        assert_eq!(shorten("~/日本語", 8), "~/日本語");
        assert_eq!(shorten("~/日本語", 7), "…日本語");
        assert_eq!(shorten("~/日本語", 6), "…本語");
    }
}
