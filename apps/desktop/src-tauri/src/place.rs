//! Size and position of the last window, for the next one.

use std::{fs, path::Path};

use serde::{Deserialize, Serialize};
use tauri::{LogicalSize, Monitor, PhysicalPosition, PhysicalSize, WebviewWindow};

pub const MIN_WIDTH: f64 = 640.0;
pub const MIN_HEIGHT: f64 = 440.0;
/// How far a window is moved to show that there is another one below it.
const STEP: i32 = 32;
/// What has to be on a screen so that the window can be moved with the mouse.
const VISIBLE: i32 = 96;

/// The size does not depend on the resolution of the screen, the position does.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub width: f64,
    pub height: f64,
    position: Option<(i32, i32)>,
    pub maximized: bool,
}

impl Default for Place {
    fn default() -> Self {
        Place {
            width: 960.0,
            height: 640.0,
            position: None,
            maximized: false,
        }
    }
}

/// Where a part of a screen begins, and its size.
type Area = (PhysicalPosition<i32>, PhysicalSize<u32>);

/// Everything but the taskbar, the menu bar, the dock and the like.
fn free_area(screen: &Monitor) -> Area {
    let area = screen.work_area();
    (area.position, area.size)
}

fn is_near(a: PhysicalPosition<i32>, b: PhysicalPosition<i32>) -> bool {
    a.x.abs_diff(b.x) < STEP.unsigned_abs() / 2 && a.y.abs_diff(b.y) < STEP.unsigned_abs() / 2
}

impl Place {
    pub fn read(file: &Path) -> Option<Self> {
        let place: Place = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
        let fits = |size: f64, min: f64| size.is_finite() && (min..=20_000.0).contains(&size);
        (fits(place.width, MIN_WIDTH) && fits(place.height, MIN_HEIGHT)).then_some(place)
    }

    pub fn write(&self, file: &Path) {
        if let Ok(text) = serde_json::to_vec(self) {
            // It is only a convenience.
            let _ = file.parent().map(fs::create_dir_all);
            let _ = fs::write(file, text);
        }
    }

    /// Where a window is now. If it fills the screen, `before` tells the size it has when
    /// it does not.
    pub fn of(window: &WebviewWindow, before: Option<Place>) -> Option<Self> {
        if window.is_minimized().ok()? || window.is_fullscreen().ok()? {
            return None;
        }
        if window.is_maximized().ok()? {
            return Some(Place {
                maximized: true,
                ..before.unwrap_or_default()
            });
        }
        let size: LogicalSize<f64> = window
            .inner_size()
            .ok()?
            .to_logical(window.scale_factor().ok()?);
        let position = window.outer_position().ok();
        Some(Place {
            width: size.width.max(MIN_WIDTH),
            height: size.height.max(MIN_HEIGHT),
            position: position.map(|p| (p.x, p.y)),
            maximized: false,
        })
    }

    /// The last position if one could see the window there, or else one where all of it can be
    /// seen, a little aside of others.
    pub fn position_on(
        &self,
        window: &WebviewWindow,
        others: &[PhysicalPosition<i32>],
    ) -> Option<PhysicalPosition<i32>> {
        let screens = window.available_monitors().ok()?;
        let screens: Vec<Area> = screens.iter().map(free_area).collect();
        let scale = window.scale_factor().ok()?;
        let size = LogicalSize::new(self.width, self.height).to_physical(scale);
        let last = self.free_position(size, &screens, others);
        // Window managers of Linux know better where there is room. Windows does not care
        // whether the lower end is behind the taskbar.
        if last.is_some() || cfg!(target_os = "linux") {
            return last;
        }
        let screen = window.current_monitor().ok().flatten();
        let screen = screen.or_else(|| window.primary_monitor().ok().flatten())?;
        let with_frame = window.outer_size().ok()?;
        Some(middle(with_frame, free_area(&screen), others))
    }

    fn free_position(
        &self,
        size: PhysicalSize<i32>,
        screens: &[Area],
        others: &[PhysicalPosition<i32>],
    ) -> Option<PhysicalPosition<i32>> {
        let (mut x, mut y) = self.position?;
        while others
            .iter()
            .any(|other| is_near(*other, PhysicalPosition::new(x, y)))
        {
            x = x.saturating_add(STEP);
            y = y.saturating_add(STEP);
        }
        let is_visible = screens.iter().any(|(at, screen)| {
            let right = at.x.saturating_add_unsigned(screen.width);
            let bottom = at.y.saturating_add_unsigned(screen.height);
            let title = y >= at.y && y.saturating_add(VISIBLE) <= bottom;
            title
                && x.saturating_add(VISIBLE) <= right
                && x.saturating_add(size.width) >= at.x.saturating_add(VISIBLE)
        });
        is_visible.then_some(PhysicalPosition::new(x, y))
    }
}

/// In the middle of an area, or rather a little above it, which looks more like the middle.
fn middle(
    size: PhysicalSize<u32>,
    (at, area): Area,
    others: &[PhysicalPosition<i32>],
) -> PhysicalPosition<i32> {
    let room = |area: u32, size: u32| i32::try_from(area.saturating_sub(size)).unwrap_or(0);
    let (right, down) = (room(area.width, size.width), room(area.height, size.height));
    let (mut x, mut y) = (right / 2, down / 5 * 2);
    loop {
        let position = PhysicalPosition::new(at.x.saturating_add(x), at.y.saturating_add(y));
        let is_taken = others.iter().any(|other| is_near(*other, position));
        if !is_taken || x + STEP > right || y + STEP > down {
            return position;
        }
        x += STEP;
        y += STEP;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: PhysicalSize<i32> = PhysicalSize {
        width: 960,
        height: 640,
    };

    fn at(x: i32, y: i32) -> Place {
        Place {
            position: Some((x, y)),
            ..Place::default()
        }
    }

    #[test]
    fn a_window_does_not_appear_where_no_screen_is() {
        let screens = [
            (PhysicalPosition::new(0, 0), PhysicalSize::new(1920, 1080)),
            (
                PhysicalPosition::new(-1280, 0),
                PhysicalSize::new(1280, 1024),
            ),
        ];
        let position = |place: Place| place.free_position(SIZE, &screens, &[]);
        assert_eq!(position(at(100, 50)), Some(PhysicalPosition::new(100, 50)));
        assert_eq!(
            position(at(-1200, 0)),
            Some(PhysicalPosition::new(-1200, 0))
        );
        for gone in [at(2500, 50), at(100, 1070), at(100, -40), at(-2300, 0)] {
            assert_eq!(position(gone), None, "{gone:?}");
        }
        assert_eq!(position(Place::default()), None);
    }

    #[test]
    fn windows_do_not_cover_each_other() {
        let screens = [(PhysicalPosition::new(0, 0), PhysicalSize::new(1920, 1080))];
        let others = [
            PhysicalPosition::new(100, 50),
            PhysicalPosition::new(132, 82),
        ];
        assert_eq!(
            at(100, 50).free_position(SIZE, &screens, &others),
            Some(PhysicalPosition::new(164, 114))
        );
    }

    #[test]
    fn the_first_window_is_not_behind_the_taskbar() {
        // 1024 x 768 with the taskbar of Windows 11, and a window with its frame.
        let area = (PhysicalPosition::new(0, 0), PhysicalSize::new(1024, 720));
        let size = PhysicalSize::new(976, 679);
        assert_eq!(middle(size, area, &[]), PhysicalPosition::new(24, 16));
        // There is no room for another one beside it.
        let first = [PhysicalPosition::new(24, 16)];
        assert_eq!(middle(size, area, &first), first[0]);

        let area = (
            PhysicalPosition::new(-1920, 25),
            PhysicalSize::new(1920, 1000),
        );
        let size = PhysicalSize::new(960, 640);
        let first = middle(size, area, &[]);
        assert_eq!(first, PhysicalPosition::new(-1440, 169));
        assert_eq!(
            middle(size, area, &[first]),
            PhysicalPosition::new(-1408, 201)
        );
        // It is larger than the screen.
        let size = PhysicalSize::new(4000, 3000);
        assert_eq!(middle(size, area, &[]), area.0);
    }

    #[test]
    fn nonsense_in_the_file_is_ignored() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("state/window.json");
        at(1, 2).write(&file);
        assert_eq!(Place::read(&file), Some(at(1, 2)));
        for text in [
            "",
            "{}",
            r#"{"width":1,"height":1,"position":null,"maximized":false}"#,
        ] {
            fs::write(&file, text).unwrap();
            assert_eq!(Place::read(&file), None, "{text}");
        }
    }
}
