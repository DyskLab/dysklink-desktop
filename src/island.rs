//! The island's rules: where it sits, and what it shows. The window is in `app/islandui.rs`.

/// A track playing in a media player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    pub playing: bool,
    pub artist: String,
    pub title: String,
}

/// One line of `playerctl metadata --format '{{status}}|{{artist}}|{{title}}'`. None when nothing plays or pauses.
pub fn parse_track(line: &str) -> Option<Track> {
    let mut parts = line.trim().splitn(3, '|');
    let status = parts.next()?;
    let (artist, title) = (parts.next()?.trim(), parts.next()?.trim());
    let playing = match status {
        "Playing" => true,
        "Paused" => false,
        _ => return None,
    };
    (!title.is_empty()).then(|| Track { playing, artist: artist.to_string(), title: title.to_string() })
}

/// Where the window's top-left goes so it is centred on the top edge of a display (x, y, width, height), all in
/// pixels.
pub fn position(display: (i32, i32, i32, i32), window_width: i32) -> (i32, i32) {
    let (x, y, width, _) = display;
    (x + (width - window_width) / 2, y)
}

/// The window's size in logical pixels: a pill, or open with the controls.
pub fn size(open: bool, music: bool) -> (f32, f32) {
    match (open, music) {
        (false, _) => (280.0, 44.0),
        (true, false) => (360.0, 122.0),
        (true, true) => (380.0, 130.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_are_read_from_playerctl() {
        assert_eq!(
            parse_track("Playing|Nadin Amizah|Bertaut\n"),
            Some(Track { playing: true, artist: "Nadin Amizah".into(), title: "Bertaut".into() })
        );
        assert!(!parse_track("Paused||Podcast 12").unwrap().playing);
        assert_eq!(parse_track("Stopped|a|b"), None);
        assert_eq!(parse_track("Playing|a|"), None);
        assert_eq!(parse_track(""), None);
        // A title with a bar in it stays whole.
        assert_eq!(parse_track("Playing|A|B | C").unwrap().title, "B | C");
    }

    #[test]
    fn the_island_is_centred_on_the_top_edge() {
        assert_eq!(position((0, 0, 1920, 1080), 280), (820, 0));
        assert_eq!(position((1920, 0, 2560, 1440), 380), (1920 + 1090, 0));
    }

    #[test]
    fn it_is_bigger_when_open() {
        assert!(size(true, false).1 > size(false, false).1);
        assert!(size(true, true).0 >= size(true, false).0);
    }
}
