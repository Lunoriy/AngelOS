//! Pure desktop-pet animation state. No scheduler, heap, or framebuffer access.

pub const WIDTH: usize = 96;
pub const HEIGHT: usize = 104;
pub const FRAME_BYTES: usize = WIDTH * HEIGHT * 4;
pub const FRAME_COUNT: usize = 85;
const ROW_START: [usize; 11] = [0, 6, 14, 22, 26, 31, 39, 45, 51, 73, 79];
const LOOK_START: usize = 57;
const GAZE_HOLD_MS: u64 = 1200;

// The resting pose holds for most of its cycle. Gestures are one-shots.
const IDLE: &[u16] = &[3400, 110, 110, 140, 140, 320];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Gesture {
    RunRight,
    RunLeft,
    Wave,
    Jump,
    Fail,
    Wait,
    Work,
    Review,
    Bow,
    Cheer,
}

impl Gesture {
    pub fn from_command(command: &str) -> Option<Self> {
        Some(match command {
            "run-right" => Self::RunRight,
            "run-left" => Self::RunLeft,
            "wave" => Self::Wave,
            "jump" => Self::Jump,
            "fail" => Self::Fail,
            "wait" => Self::Wait,
            "work" => Self::Work,
            "review" => Self::Review,
            "bow" => Self::Bow,
            "cheer" => Self::Cheer,
            _ => return None,
        })
    }

    fn row(self) -> usize {
        match self {
            Self::RunRight => 1,
            Self::RunLeft => 2,
            Self::Wave => 3,
            Self::Jump => 4,
            Self::Fail => 5,
            Self::Wait => 6,
            Self::Work => 7,
            Self::Review => 8,
            Self::Bow => 9,
            Self::Cheer => 10,
        }
    }

    fn durations(self) -> &'static [u16] {
        match self {
            Self::RunRight | Self::RunLeft => &[120, 120, 120, 120, 120, 120, 120, 220],
            Self::Wave => &[140, 140, 140, 280],
            Self::Jump => &[140, 140, 140, 140, 280],
            Self::Fail => &[140, 140, 140, 140, 140, 140, 140, 240],
            Self::Wait => &[150, 150, 150, 150, 150, 260],
            Self::Work => &[120, 120, 120, 120, 120, 220],
            Self::Review => &[150, 150, 150, 150, 150, 280],
            Self::Bow => &[110, 125, 135, 250, 140, 180],
            Self::Cheer => &[110, 100, 120, 310, 120, 180],
        }
    }
}

fn duration(durations: &[u16]) -> u64 {
    durations.iter().map(|&time| u64::from(time)).sum()
}

fn pose(durations: &[u16], mut elapsed_ms: u64) -> Option<usize> {
    for (index, &time) in durations.iter().enumerate() {
        let time = u64::from(time);
        if elapsed_ms < time {
            return Some(index);
        }
        elapsed_ms -= time;
    }
    None
}

/// Clockwise from up, using the sixteen poses built into the sprite sheet.
/// A small dead zone around the face avoids flickering when the cursor is close.
pub fn direction(dx: i32, dy: i32) -> Option<usize> {
    let x = i64::from(dx).abs();
    let y = i64::from(dy).abs();
    if x.max(y) < 8 {
        return None;
    }

    // Tangents of 11.25, 33.75, 56.25, and 78.75 degrees, times 1000.
    let first = [199, 668, 1497, 5027]
        .iter()
        .take_while(|&&boundary| x * 1000 >= y * boundary)
        .count();
    let clockwise = match (dx >= 0, dy <= 0) {
        (true, true) => first,
        (true, false) => 8 - first,
        (false, false) => 8 + first,
        (false, true) => (16 - first) % 16,
    };
    Some(clockwise)
}

pub struct Player {
    idle_since: u64,
    gesture: Option<(Gesture, u64)>,
    pointer: (i32, i32),
    gaze: Option<(usize, u64)>,
}

impl Player {
    pub fn new(now: u64, pointer: (i32, i32)) -> Self {
        Self {
            idle_since: now,
            gesture: None,
            pointer,
            gaze: None,
        }
    }

    pub fn play(&mut self, gesture: Gesture, now: u64) {
        self.gesture = Some((gesture, now));
        self.gaze = None;
    }

    pub fn observe(&mut self, pointer: (i32, i32), face: (i32, i32), now: u64) {
        if self.pointer != pointer {
            self.pointer = pointer;
            self.gaze = direction(
                pointer.0.saturating_sub(face.0),
                pointer.1.saturating_sub(face.1),
            )
            .map(|dir| (dir, now.saturating_add(GAZE_HOLD_MS)));
        }
    }

    pub fn frame(&mut self, now: u64) -> usize {
        if let Some((gesture, started)) = self.gesture {
            if let Some(index) = pose(gesture.durations(), now.saturating_sub(started)) {
                return ROW_START[gesture.row()] + index;
            }
            self.gesture = None;
            self.idle_since = now;
        }
        if let Some((dir, until)) = self.gaze {
            if now < until {
                return LOOK_START + dir;
            }
            self.gaze = None;
            self.idle_since = now;
        }
        pose(IDLE, now.saturating_sub(self.idle_since) % duration(IDLE)).unwrap_or(0)
    }
}

/// A one-shot dash from the current position to the left edge and back home.
pub struct Patrol {
    started: u64,
    start_x: i32,
    left_x: i32,
    home_x: i32,
}

#[derive(Debug, Eq, PartialEq)]
pub struct PatrolSample {
    pub x: i32,
    pub frame: usize,
    pub done: bool,
}

impl Patrol {
    const SPEED: u64 = 280; // Pixels per second.
    const TURN_MS: u64 = 170;

    pub fn new(now: u64, x: i32, left_x: i32, home_x: i32) -> Option<Self> {
        if left_x >= home_x {
            return None;
        }
        Some(Self {
            started: now,
            start_x: x.clamp(left_x, home_x),
            left_x,
            home_x,
        })
    }

    fn leg_time(distance: u64) -> u64 {
        (distance * 1000).div_ceil(Self::SPEED)
    }

    fn gait(g: Gesture, elapsed: u64) -> usize {
        // Equal steps for the loop, without the standalone preview's held end.
        ROW_START[g.row()] + ((elapsed / 95) % 8) as usize
    }

    pub fn sample(&self, now: u64) -> PatrolSample {
        let elapsed = now.saturating_sub(self.started);
        let outward = Self::leg_time(self.start_x.abs_diff(self.left_x) as u64);
        if elapsed < outward {
            let walked = (elapsed * Self::SPEED / 1000) as i32;
            return PatrolSample {
                x: self.start_x - walked,
                frame: Self::gait(Gesture::RunLeft, elapsed),
                done: false,
            };
        }
        let return_time = elapsed - outward;
        if return_time < Self::TURN_MS {
            return PatrolSample {
                x: self.left_x,
                frame: 0,
                done: false,
            };
        }
        let elapsed = return_time - Self::TURN_MS;
        let homeward = Self::leg_time(self.home_x.abs_diff(self.left_x) as u64);
        if elapsed < homeward {
            let walked = (elapsed * Self::SPEED / 1000) as i32;
            return PatrolSample {
                x: self.left_x + walked,
                frame: Self::gait(Gesture::RunRight, elapsed),
                done: false,
            };
        }
        PatrolSample {
            x: self.home_x,
            frame: 0,
            done: true,
        }
    }
}

/// Copy one little-endian ARGB frame into a compositor surface.
pub fn copy_frame(atlas: &[u8], frame: usize, pixels: &mut [u32]) -> bool {
    if frame >= FRAME_COUNT || pixels.len() != WIDTH * HEIGHT {
        return false;
    }
    let start = frame * FRAME_BYTES;
    let Some(bytes) = atlas.get(start..start + FRAME_BYTES) else {
        return false;
    };
    for (pixel, chunk) in pixels.iter_mut().zip(bytes.chunks_exact(4)) {
        *pixel = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clockwise_gaze_maps_all_sixteen_directions() {
        let points = [
            (0, -100),
            (40, -100),
            (100, -100),
            (100, -40),
            (100, 0),
            (100, 40),
            (100, 100),
            (40, 100),
            (0, 100),
            (-40, 100),
            (-100, 100),
            (-100, 40),
            (-100, 0),
            (-100, -40),
            (-100, -100),
            (-40, -100),
        ];
        for (i, (x, y)) in points.into_iter().enumerate() {
            assert_eq!(direction(x, y), Some(i));
        }
        assert_eq!(direction(0, 0), None);
        assert_eq!(direction(-7, 7), None);
        assert_eq!(direction(i32::MIN, 0), Some(12));
    }

    #[test]
    fn gaze_yields_to_gesture_then_expires_back_to_idle() {
        let mut player = Player::new(0, (0, 0));
        assert_eq!(player.frame(3400), 1);
        player.observe((100, 0), (0, 0), 3450);
        assert_eq!(player.frame(3450), 61);
        player.play(Gesture::Jump, 3500);
        player.observe((-100, 0), (0, 0), 3580);
        assert_eq!(player.frame(3780), 28);
        assert_eq!(player.frame(4340), 69);
        assert_eq!(player.frame(4780), 0);
        player.observe((-100, 0), (0, 0), 5000);
        assert_eq!(player.frame(5000), 0);
    }

    #[test]
    fn all_gestures_start_and_stop_in_their_own_row() {
        let names = [
            "run-right",
            "run-left",
            "wave",
            "jump",
            "fail",
            "wait",
            "work",
            "review",
            "bow",
            "cheer",
        ];
        let counts = [8, 8, 4, 5, 8, 6, 6, 6, 6, 6];
        for (i, name) in names.into_iter().enumerate() {
            let g = Gesture::from_command(name).unwrap();
            let elapsed = duration(g.durations());
            let mut player = Player::new(0, (0, 0));
            player.play(g, 0);
            assert_eq!(player.frame(0), ROW_START[i + 1]);
            assert_eq!(player.frame(elapsed - 1), ROW_START[i + 1] + counts[i] - 1);
            assert_eq!(player.frame(elapsed), 0);
        }
        assert_eq!(Gesture::from_command("garbage"), None);
    }

    #[test]
    fn patrol_traverses_both_legs_and_never_overshoots() {
        let p = Patrol::new(100, 300, 20, 300).unwrap();
        assert_eq!(
            p.sample(100),
            PatrolSample {
                x: 300,
                frame: 14,
                done: false
            }
        );
        assert_eq!(p.sample(600).x, 160);
        assert_eq!(
            p.sample(1100),
            PatrolSample {
                x: 20,
                frame: 0,
                done: false
            }
        );
        assert_eq!(
            p.sample(1270),
            PatrolSample {
                x: 20,
                frame: 6,
                done: false
            }
        );
        assert_eq!(p.sample(1770).x, 160);
        assert_eq!(
            p.sample(2270),
            PatrolSample {
                x: 300,
                frame: 0,
                done: true
            }
        );
        assert!(Patrol::new(0, 0, 0, 0).is_none());
    }

    #[test]
    fn sprite_copy_preserves_straight_alpha_and_checks_ranges() {
        let mut bytes = vec![0; FRAME_BYTES];
        bytes[..4].copy_from_slice(&[0x11, 0x22, 0x33, 0x78]);
        let mut pixels = vec![0; WIDTH * HEIGHT];
        assert!(copy_frame(&bytes, 0, &mut pixels));
        assert_eq!(pixels[0], 0x78_33_22_11);
        assert!(!copy_frame(&bytes, 1, &mut pixels));
        assert!(!copy_frame(&bytes, FRAME_COUNT, &mut pixels));
        assert!(!copy_frame(&bytes, 0, &mut pixels[..1]));
    }
}
