//! The mascot, a helmeted robot wasp, drawn from shapes so that it can be shown at any size.
//! Head and helmet follow the Stabia emblem; body and wings follow `STABIABOT.jpeg`.
//! Two pixels fill a terminal cell, using half blocks.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

type Rgb = [u8; 3];
type Point = (f32, f32);

const NIGHT: Rgb = [14, 17, 22];
const INK: Rgb = [12, 20, 48];
const YELLOW: Rgb = [250, 204, 21];
const YELLOW_LIGHT: Rgb = [254, 240, 138];
const AMBER: Rgb = [217, 150, 10];
const BLUE: Rgb = [37, 99, 235];
const BLUE_LIGHT: Rgb = [96, 165, 250];
const BLUE_DARK: Rgb = [26, 44, 110];
const CYAN: Rgb = [34, 211, 238];
const SKY: Rgb = [56, 189, 248];
const WHITE: Rgb = [235, 248, 255];
const STEEL: Rgb = [148, 163, 184];
const BLUSH: Rgb = [251, 146, 60];

/// The part of the drawing to show: x, y, width, height.
pub type View = [f32; 4];
pub const WHOLE: View = [20.0, 40.0, 360.0, 440.0];
pub const HEAD: View = [52.0, 52.0, 296.0, 284.0];

/// The face it makes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mood {
    /// Nothing to do: calm, blinking.
    #[default]
    Idle,
    /// Concentrated: brows down, eyes narrowed, a light going round them.
    Working,
    /// Looking at the user: wide amber eyes, open mouth, a question mark.
    Waiting,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Pose {
    /// Seconds since the start: drives floating, flapping and pulsing.
    pub time: f32,
    pub mood: Mood,
}

enum Shape {
    Ellipse { center: Point, radii: Point, angle: f32 },
    Polygon(Vec<Point>),
    Line(Vec<Point>, f32),
}

impl Shape {
    fn contains(&self, x: f32, y: f32) -> bool {
        match self {
            Shape::Ellipse { center, radii, angle } => {
                let (sin, cos) = angle.sin_cos();
                let (dx, dy) = (x - center.0, y - center.1);
                let (u, v) = (dx * cos + dy * sin, dy * cos - dx * sin);
                (u / radii.0).powi(2) + (v / radii.1).powi(2) <= 1.0
            }
            Shape::Polygon(points) => {
                let mut inside = false;
                let mut last = points.len() - 1;
                for (i, &(xi, yi)) in points.iter().enumerate() {
                    let (xj, yj) = points[last];
                    if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
                        inside = !inside;
                    }
                    last = i;
                }
                inside
            }
            Shape::Line(points, width) => points.windows(2).any(|w| {
                let ((ax, ay), (bx, by)) = (w[0], w[1]);
                let (dx, dy) = (bx - ax, by - ay);
                let along = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy).max(f32::EPSILON)).clamp(0.0, 1.0);
                (x - ax - along * dx).hypot(y - ay - along * dy) <= width / 2.0
            }),
        }
    }

    /// Left, top, right, bottom.
    fn bounds(&self) -> [f32; 4] {
        let around = |points: &[Point], pad: f32| {
            points.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, p| {
                [b[0].min(p.0 - pad), b[1].min(p.1 - pad), b[2].max(p.0 + pad), b[3].max(p.1 + pad)]
            })
        };
        match self {
            Shape::Ellipse { center, radii, .. } => {
                let r = radii.0.max(radii.1);
                around(&[*center], r)
            }
            Shape::Polygon(points) => around(points, 0.0),
            Shape::Line(points, width) => around(points, width / 2.0),
        }
    }
}

fn circle(x: f32, y: f32, r: f32) -> Shape {
    ellipse(x, y, r, r, 0.0)
}

fn ellipse(x: f32, y: f32, rx: f32, ry: f32, angle: f32) -> Shape {
    Shape::Ellipse { center: (x, y), radii: (rx, ry), angle }
}

/// Appends a cubic curve to a path.
fn curve(path: &mut Vec<Point>, c1: Point, c2: Point, end: Point) {
    let start = *path.last().unwrap_or(&end);
    for i in 1..=14 {
        let t = i as f32 / 14.0;
        let u = 1.0 - t;
        let at = |a: f32, b: f32, c: f32, d: f32| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d;
        path.push((at(start.0, c1.0, c2.0, end.0), at(start.1, c1.1, c2.1, end.1)));
    }
}

fn quad(path: &mut Vec<Point>, control: Point, end: Point) {
    let start = *path.last().unwrap_or(&end);
    let third = |a: Point| (a.0 + (control.0 - a.0) * 2.0 / 3.0, a.1 + (control.1 - a.1) * 2.0 / 3.0);
    curve(path, third(start), third(end), end);
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    std::array::from_fn(|i| (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * t) as u8)
}

/// A colour, or a gradient from the top `y` to the bottom one.
enum Paint {
    Flat(Rgb),
    Down(f32, f32, [Rgb; 3]),
}

impl Paint {
    fn at(&self, y: f32) -> Rgb {
        match self {
            Paint::Flat(c) => *c,
            Paint::Down(top, bottom, [a, b, c]) => {
                let t = ((y - top) / (bottom - top)).clamp(0.0, 1.0);
                if t < 0.5 {
                    mix(*a, *b, t * 2.0)
                } else {
                    mix(*b, *c, t * 2.0 - 1.0)
                }
            }
        }
    }
}

const SAMPLES: usize = 2;

struct Canvas {
    width: usize,
    height: usize,
    /// Premultiplied colour and coverage, `SAMPLES` per pixel side.
    samples: Vec<[f32; 4]>,
    scale: f32,
    origin: Point,
    /// Added to everything drawn: the floating of the head.
    shift: Point,
}

impl Canvas {
    fn new(width: usize, height: usize, view: View) -> Self {
        let (w, h) = ((width * SAMPLES) as f32, (height * SAMPLES) as f32);
        let scale = (w / view[2]).min(h / view[3]);
        Self {
            width,
            height,
            samples: vec![[0.0; 4]; width * height * SAMPLES * SAMPLES],
            scale,
            origin: (view[0] - (w / scale - view[2]) / 2.0, view[1] - (h / scale - view[3]) / 2.0),
            shift: (0.0, 0.0),
        }
    }

    fn fill_within(&mut self, shape: Shape, paint: Paint, alpha: f32, clip: Option<&Shape>) {
        let (stride, rows) = (self.width * SAMPLES, self.height * SAMPLES);
        let [left, top, right, bottom] = shape.bounds();
        let column = |x: f32, shift: f32| ((x + shift - self.origin.0) * self.scale).max(0.0) as usize;
        let row = |y: f32, shift: f32| ((y + shift - self.origin.1) * self.scale).max(0.0) as usize;
        let columns = column(left, self.shift.0)..(column(right, self.shift.0) + 1).min(stride);
        for r in row(top, self.shift.1)..(row(bottom, self.shift.1) + 1).min(rows) {
            let y = self.origin.1 + (r as f32 + 0.5) / self.scale - self.shift.1;
            for c in columns.clone() {
                let x = self.origin.0 + (c as f32 + 0.5) / self.scale - self.shift.0;
                if !shape.contains(x, y) || clip.is_some_and(|k| !k.contains(x, y)) {
                    continue;
                }
                let color = paint.at(y);
                let under = &mut self.samples[r * stride + c];
                for i in 0..3 {
                    under[i] = f32::from(color[i]) * alpha + under[i] * (1.0 - alpha);
                }
                under[3] = alpha + under[3] * (1.0 - alpha);
            }
        }
    }

    fn fill(&mut self, shape: Shape, paint: Paint, alpha: f32) {
        self.fill_within(shape, paint, alpha, None);
    }

    fn flat(&mut self, shape: Shape, color: Rgb) {
        self.fill(shape, Paint::Flat(color), 1.0);
    }

    /// Filled, with a dark edge.
    fn plate(&mut self, path: Vec<Point>, paint: Paint) {
        let mut edge = path.clone();
        edge.extend(path.first().copied());
        self.fill(Shape::Polygon(path), paint, 1.0);
        self.flat(Shape::Line(edge, 4.0), INK);
    }

    /// The colour of a pixel; `None` where nothing was drawn.
    fn pixel(&self, x: usize, y: usize) -> Option<Rgb> {
        let mut sum = [0.0f32; 4];
        for dy in 0..SAMPLES {
            for dx in 0..SAMPLES {
                let s = self.samples[(y * SAMPLES + dy) * self.width * SAMPLES + x * SAMPLES + dx];
                for i in 0..4 {
                    sum[i] += s[i] / (SAMPLES * SAMPLES) as f32;
                }
            }
        }
        (sum[3] > 0.2).then(|| std::array::from_fn(|i| (sum[i] + f32::from(NIGHT[i]) * (1.0 - sum[3])) as u8))
    }
}

fn helmet_paint() -> Paint {
    Paint::Down(78.0, 296.0, [BLUE_LIGHT, BLUE, BLUE_DARK])
}

fn brass() -> Paint {
    Paint::Down(78.0, 240.0, [YELLOW_LIGHT, YELLOW, AMBER])
}

/// A four-pointed star.
fn star(x: f32, y: f32, r: f32) -> Shape {
    let n = r * 0.22;
    Shape::Polygon(vec![
        (x, y - r), (x + n, y - n), (x + r, y), (x + n, y + n),
        (x, y + r), (x - n, y + n), (x - r, y), (x - n, y - n),
    ])
}

fn sparkles(c: &mut Canvas, pose: Pose) {
    let places: [(f32, f32, Rgb); 6] = [
        (58.0, 150.0, YELLOW), (345.0, 120.0, CYAN), (42.0, 262.0, CYAN),
        (360.0, 268.0, YELLOW_LIGHT), (78.0, 445.0, BLUE_LIGHT), (326.0, 438.0, YELLOW),
    ];
    for (i, (x, y, color)) in places.into_iter().enumerate() {
        let twinkle = 0.5 + 0.5 * (pose.time * 3.0 + i as f32 * 1.7).sin();
        c.fill(star(x, y, 5.0 + 9.0 * twinkle), Paint::Flat(color), 0.35 + 0.6 * twinkle);
    }
}

fn wings(c: &mut Canvas, pose: Pose) {
    let beat = (pose.time * match pose.mood {
        Mood::Working => 38.0,
        Mood::Waiting => 16.0,
        Mood::Idle => 7.0,
    }).sin() * 0.16;
    for side in [-1.0f32, 1.0] {
        for (dx, dy, rx, ry, tilt) in [(122.0, 318.0, 70.0, 30.0, 0.38), (108.0, 366.0, 54.0, 22.0, -0.12)] {
            let angle = side * -(tilt + beat);
            let center = (200.0 + side * dx, dy - beat * 40.0);
            c.fill(ellipse(center.0, center.1, rx + 3.0, ry + 3.0, angle), Paint::Flat(SKY), 0.55);
            c.fill(ellipse(center.0, center.1, rx, ry, angle), Paint::Flat([200, 228, 255]), 0.5);
            let (sin, cos) = angle.sin_cos();
            let along = |t: f32| (center.0 + cos * rx * t, center.1 + sin * rx * t);
            c.fill(Shape::Line(vec![along(-0.85), along(0.85)], 3.5), Paint::Flat(BLUE), 0.9);
            for (t, up) in [(-0.45, -0.6), (-0.1, 0.6), (0.3, -0.6), (0.55, 0.45)] {
                let from = along(t);
                let to = (from.0 + side * 15.0, from.1 + ry * up);
                c.flat(Shape::Line(vec![from, to], 2.5), BLUE_LIGHT);
                c.flat(circle(to.0, to.1, 3.2), if up < 0.0 { YELLOW } else { CYAN });
            }
        }
    }
}

fn body(c: &mut Canvas, pose: Pose) {
    let pulse = 0.5 + 0.5 * (pose.time * 3.2).sin();
    for side in [-1.0f32, 1.0] {
        let x = |d: f32| 200.0 + side * d;
        // Arm, elbow, wrist cuff and two little claws.
        c.flat(Shape::Line(vec![(x(56.0), 346.0), (x(86.0), 370.0), (x(89.0), 398.0)], 14.0), BLUE_DARK);
        c.flat(circle(x(86.0), 370.0, 9.0), YELLOW);
        c.flat(circle(x(89.0), 408.0, 11.0), BLUE);
        c.flat(Shape::Line(vec![(x(79.0), 398.0), (x(99.0), 398.0)], 5.0), YELLOW);
        for claw in [-7.0, 7.0] {
            c.flat(Shape::Line(vec![(x(89.0) + claw, 414.0), (x(89.0) + claw * 1.3, 426.0)], 6.0), BLUE_LIGHT);
        }
        // Leg and boot.
        c.flat(Shape::Line(vec![(x(30.0), 420.0), (x(38.0), 452.0)], 17.0), BLUE_DARK);
        c.flat(circle(x(34.0), 436.0, 7.0), YELLOW);
        c.flat(ellipse(x(43.0), 460.0, 23.0, 14.0, 0.0), BLUE);
        c.flat(Shape::Line(vec![(x(28.0), 455.0), (x(58.0), 455.0)], 4.5), YELLOW);
    }
    // The sting.
    c.flat(Shape::Polygon(vec![(186.0, 434.0), (214.0, 434.0), (200.0, 480.0)]), BLUE_LIGHT);
    c.flat(Shape::Line(vec![(200.0, 446.0), (200.0, 470.0)], 3.0), WHITE);
    let shell = || ellipse(200.0, 377.0, 68.0, 66.0, 0.0);
    c.flat(ellipse(200.0, 377.0, 71.0, 69.0, 0.0), INK);
    c.fill(shell(), Paint::Down(320.0, 440.0, [YELLOW_LIGHT, YELLOW, AMBER]), 1.0);
    for y in [352.0, 394.0] {
        let band = Shape::Polygon(vec![(100.0, y), (300.0, y), (300.0, y + 22.0), (100.0, y + 22.0)]);
        c.fill_within(band, Paint::Down(y, y + 22.0, [BLUE_LIGHT, BLUE, BLUE_DARK]), 1.0, Some(&shell()));
        for x in [152.0, 248.0] {
            c.flat(circle(x, y + 11.0, 3.2), YELLOW_LIGHT);
        }
    }
    // Shine on the shell, collar and shoulder plates.
    c.fill_within(ellipse(172.0, 340.0, 24.0, 12.0, -0.5), Paint::Flat(WHITE), 0.35, Some(&shell()));
    c.flat(Shape::Line(vec![(166.0, 324.0), (200.0, 336.0), (234.0, 324.0)], 9.0), BLUE);
    for side in [-1.0f32, 1.0] {
        let x = 200.0 + side * 58.0;
        c.flat(circle(x, 343.0, 17.0), INK);
        c.flat(circle(x, 343.0, 14.0), BLUE);
        c.flat(circle(x, 343.0, 5.0), YELLOW);
    }
    // The core on the chest.
    c.fill(circle(200.0, 363.0, 19.0), Paint::Flat(CYAN), 0.15 + 0.3 * pulse);
    c.flat(circle(200.0, 363.0, 13.0), INK);
    c.flat(circle(200.0, 363.0, 10.0), YELLOW);
    c.flat(star(200.0, 363.0, 10.0), WHITE);
}

fn head(c: &mut Canvas, pose: Pose) {
    let swing = (pose.time * 1.85).sin() * 6.0;
    for side in [-1.0f32, 1.0] {
        let x = |d: f32| 200.0 + side * d;
        let tip = (x(97.0) - side * swing * 0.4, 70.0 + swing);
        let mut stalk = vec![(x(56.0), 118.0)];
        quad(&mut stalk, (x(76.0), 84.0), tip);
        c.flat(Shape::Line(stalk, 8.0), STEEL);
        c.fill(circle(tip.0, tip.1, 20.0), Paint::Flat(YELLOW), 0.3);
        c.flat(circle(tip.0, tip.1, 12.0), YELLOW);
        c.flat(circle(tip.0 - 3.0, tip.1 - 3.0, 4.5), WHITE);
        c.flat(circle(x(68.0), 100.0, 6.0), BLUE_LIGHT);
        c.flat(ellipse(x(122.0), 225.0, 17.0, 37.0, 0.0), BLUE);
        c.flat(circle(x(126.0), 225.0, 12.0), YELLOW);
        c.flat(circle(x(127.0), 225.0, 6.0), CYAN);
    }

    let face = circle(200.0, 215.0, 118.0);
    c.flat(circle(200.0, 215.0, 121.0), INK);
    c.fill(circle(200.0, 215.0, 118.0), Paint::Down(150.0, 335.0, [YELLOW_LIGHT, YELLOW, AMBER]), 1.0);
    for x in [125.0, 162.0, 238.0, 275.0] {
        c.fill_within(Shape::Line(vec![(x, 262.0), (x, 335.0)], 3.0), Paint::Flat(BLUE_DARK), 0.6, Some(&face));
    }
    for x in [142.0, 258.0] {
        c.fill(ellipse(x, 274.0, 17.0, 10.0, 0.0), Paint::Flat(BLUSH), 0.6);
    }

    // Visor and eyes.
    let mut visor = vec![(114.0, 218.0)];
    quad(&mut visor, (114.0, 198.0), (142.0, 198.0));
    visor.push((258.0, 198.0));
    quad(&mut visor, (286.0, 198.0), (286.0, 218.0));
    quad(&mut visor, (286.0, 254.0), (252.0, 254.0));
    quad(&mut visor, (218.0, 254.0), (200.0, 242.0));
    quad(&mut visor, (182.0, 254.0), (148.0, 254.0));
    quad(&mut visor, (114.0, 254.0), (114.0, 218.0));
    let glass = Shape::Polygon(visor.clone());
    c.plate(visor, Paint::Flat(BLUE_DARK));
    let pulse = 0.5 + 0.5 * (pose.time * 2.6).sin();
    match pose.mood {
        Mood::Idle => {
            // A blink of a fifth of a second every four seconds.
            let shut = pose.time % 4.0 > 3.8;
            for x in [156.0, 244.0] {
                if shut {
                    let mut lid = vec![(x - 20.0, 224.0)];
                    quad(&mut lid, (x, 240.0), (x + 20.0, 224.0));
                    c.flat(Shape::Line(lid, 8.0), CYAN);
                    continue;
                }
                c.fill_within(circle(x, 226.0, 28.0), Paint::Flat(CYAN), 0.18 + 0.2 * pulse, Some(&glass));
                c.flat(circle(x, 226.0, 21.0), mix(BLUE, CYAN, pulse * 0.6));
                c.flat(circle(x, 226.0, 14.0), CYAN);
                c.flat(circle(x - 4.0, 221.0, 6.0), WHITE);
                c.flat(circle(x + 6.0, 233.0, 3.0), WHITE);
            }
        }
        Mood::Working => {
            for (x, side) in [(156.0, -1.0f32), (244.0, 1.0)] {
                c.fill_within(ellipse(x, 230.0, 27.0, 12.0, 0.0), Paint::Flat(WHITE), 0.95, Some(&glass));
                let turn = pose.time * 7.0 * side;
                c.flat(circle(x + turn.cos() * 15.0, 230.0 + turn.sin() * 5.0, 8.0), BLUE);
                // Brows drawn down towards the middle.
                c.flat(Shape::Line(vec![(x + side * 30.0, 196.0), (x - side * 22.0, 216.0)], 11.0), INK);
            }
            let scan = 200.0 + (pose.time * 1.3).fract() * 56.0;
            c.fill_within(Shape::Line(vec![(110.0, scan), (290.0, scan)], 7.0), Paint::Flat(CYAN), 0.45, Some(&glass));
        }
        Mood::Waiting => {
            for x in [156.0, 244.0] {
                c.fill_within(circle(x, 226.0, 34.0), Paint::Flat(YELLOW), 0.25 + 0.35 * pulse, Some(&glass));
                c.flat(circle(x, 226.0, 27.0), YELLOW);
                c.flat(circle(x, 228.0, 13.0), INK);
                c.flat(circle(x - 6.0, 219.0, 8.0), WHITE);
            }
        }
    }

    match pose.mood {
        Mood::Idle => {
            let mut smile = vec![(168.0, 280.0)];
            quad(&mut smile, (200.0, 306.0), (232.0, 280.0));
            c.flat(Shape::Line(smile, 7.0), INK);
        }
        Mood::Working => c.flat(Shape::Line(vec![(176.0, 292.0), (224.0, 286.0)], 9.0), INK),
        Mood::Waiting => {
            c.flat(ellipse(200.0, 293.0, 19.0, 22.0, 0.0), INK);
            c.flat(ellipse(200.0, 303.0, 11.0, 9.0, 0.0), BLUSH);
        }
    }

    // Roman helmet: blue dome, cheek guards, yellow crest, brow band, phoenix and rivets.
    let mut dome = vec![(84.0, 206.0)];
    curve(&mut dome, (84.0, 118.0), (134.0, 78.0), (200.0, 78.0));
    curve(&mut dome, (266.0, 78.0), (316.0, 118.0), (316.0, 206.0));
    dome.extend([(232.0, 170.0), (200.0, 194.0), (168.0, 170.0)]);
    c.plate(dome, helmet_paint());
    c.fill(ellipse(142.0, 122.0, 30.0, 11.0, -0.65), Paint::Flat(WHITE), 0.4);
    for side in [-1.0f32, 1.0] {
        let x = |d: f32| 200.0 + side * d;
        c.plate(vec![(x(116.0), 206.0), (x(84.0), 208.0), (x(76.0), 296.0), (x(108.0), 276.0)], helmet_paint());
        c.flat(Shape::Line(vec![(x(106.0), 220.0), (x(86.0), 272.0)], 4.0), YELLOW);
        c.flat(circle(x(98.0), 224.0, 4.0), YELLOW_LIGHT);
    }
    c.plate(vec![(178.0, 80.0), (222.0, 80.0), (216.0, 158.0), (184.0, 158.0)], brass());
    for y in [96.0, 108.0] {
        c.flat(Shape::Line(vec![(186.0, y), (214.0, y)], 3.0), BLUE_DARK);
    }
    let band = vec![
        (82.0, 194.0), (168.0, 152.0), (200.0, 176.0), (232.0, 152.0), (318.0, 194.0),
        (310.0, 214.0), (232.0, 178.0), (200.0, 202.0), (168.0, 178.0), (90.0, 214.0),
    ];
    c.plate(band, brass());
    for side in [-1.0f32, 1.0] {
        let x = |d: f32| 200.0 + side * d;
        c.flat(Shape::Line(vec![(x(88.0), 148.0), (x(60.0), 133.0), (x(38.0), 142.0)], 3.0), YELLOW);
        c.flat(circle(x(38.0), 142.0, 4.5), CYAN);
        c.flat(star(x(72.0), 160.0, 9.0), YELLOW_LIGHT);
    }
    let phoenix = [
        (0.0, -18.0), (6.0, -9.0), (23.0, -18.0), (14.0, -3.0), (25.0, 4.0), (9.0, 6.0), (5.0, 18.0), (0.0, 11.0),
        (-5.0, 18.0), (-9.0, 6.0), (-25.0, 4.0), (-14.0, -3.0), (-23.0, -18.0), (-6.0, -9.0),
    ];
    c.plate(phoenix.iter().map(|p| (200.0 + p.0 * 1.25, 140.0 + p.1 * 1.25)).collect(), Paint::Flat(YELLOW_LIGHT));
    for (x, y) in [(110.0, 191.0), (136.0, 178.0), (164.0, 166.0), (236.0, 166.0), (264.0, 178.0), (290.0, 191.0), (200.0, 188.0)] {
        c.flat(circle(x, y, 4.0), BLUE_DARK);
    }
}

/// A big question mark in a bubble, bouncing by the head.
fn question(c: &mut Canvas, pose: Pose) {
    let y = 108.0 + (pose.time * 5.0).sin() * 8.0;
    c.flat(circle(316.0, y, 46.0), INK);
    c.flat(circle(316.0, y, 41.0), YELLOW);
    let mut mark = vec![(300.0, y - 12.0)];
    curve(&mut mark, (300.0, y - 36.0), (338.0, y - 34.0), (334.0, y - 10.0));
    quad(&mut mark, (316.0, y), (316.0, y + 9.0));
    c.flat(Shape::Line(mark, 11.0), INK);
    c.flat(circle(316.0, y + 26.0, 7.0), INK);
}

fn draw(width: usize, height: usize, view: View, pose: Pose) -> Canvas {
    let mut canvas = Canvas::new(width, height, view);
    canvas.shift = (0.0, (pose.time * 1.5).sin() * 4.0);
    wings(&mut canvas, pose);
    body(&mut canvas, pose);
    head(&mut canvas, pose);
    canvas.shift = (0.0, 0.0);
    sparkles(&mut canvas, pose);
    if pose.mood == Mood::Waiting {
        question(&mut canvas, pose);
    }
    canvas
}

/// Puts one pixel pair into a cell; where both are empty the cell is left as it was.
pub fn put_pixels(buffer: &mut Buffer, x: u16, y: u16, top: Option<Rgb>, bottom: Option<Rgb>) {
    let Some(cell) = buffer.cell_mut((x, y)) else {
        return;
    };
    let rgb = |c: Rgb| Color::Rgb(c[0], c[1], c[2]);
    match (top, bottom) {
        (Some(t), Some(b)) => cell.set_symbol("▀").set_fg(rgb(t)).set_bg(rgb(b)),
        (Some(t), None) => cell.set_symbol("▀").set_fg(rgb(t)).set_bg(Color::Reset),
        (None, Some(b)) => cell.set_symbol("▄").set_fg(rgb(b)).set_bg(Color::Reset),
        (None, None) => return,
    };
}

/// Draws the wasp as large as `area` allows.
pub fn render(buffer: &mut Buffer, area: Rect, view: View, pose: Pose) {
    let (width, height) = (usize::from(area.width), usize::from(area.height) * 2);
    if width == 0 || height == 0 {
        return;
    }
    let canvas = draw(width, height, view, pose);
    for row in 0..area.height {
        for column in 0..area.width {
            let (x, y) = (usize::from(column), usize::from(row) * 2);
            put_pixels(buffer, area.x + column, area.y + row, canvas.pixel(x, y), canvas.pixel(x, y + 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wasp_shows_at_every_size() {
        for (w, h) in [(1, 1), (16, 7), (26, 11), (120, 40), (300, 90)] {
            let area = Rect::new(0, 0, w, h);
            let mut buffer = Buffer::empty(area);
            render(&mut buffer, area, WHOLE, Pose::default());
            if w > 1 {
                assert!(buffer.content.iter().any(|c| c.symbol() != " "), "{w}x{h}");
            }
        }
    }

    #[test]
    fn each_mood_has_its_own_face() {
        let face = |mood| {
            let canvas = draw(24, 22, HEAD, Pose { time: 0.4, mood });
            (0..22).flat_map(|y| (0..24).map(move |x| (x, y))).map(|(x, y)| canvas.pixel(x, y)).collect::<Vec<_>>()
        };
        let differing = |a: Mood, b: Mood| face(a).into_iter().zip(face(b)).filter(|(a, b)| a != b).count();
        // Enough to be told apart at the size of the avatar.
        assert!(differing(Mood::Idle, Mood::Working) > 40);
        assert!(differing(Mood::Idle, Mood::Waiting) > 80);
        assert!(differing(Mood::Working, Mood::Waiting) > 80);
    }

    /// `STABIA_DUMP=dir cargo test -p stabia-ui -- --ignored dump` writes the wasp as PPM images.
    #[test]
    #[ignore = "writes images to look at"]
    fn dump() {
        let dir = std::path::PathBuf::from(std::env::var("STABIA_DUMP").expect("STABIA_DUMP"));
        let moods = [("idle", Mood::Idle), ("working", Mood::Working), ("waiting", Mood::Waiting)];
        for (name, mood, w, h) in moods.iter().flat_map(|(n, m)| [(format!("{n}-big"), *m, 148, 142), (format!("{n}-small"), *m, 24, 22)]) {
            let canvas = draw(w, h, HEAD, Pose { time: 0.4, mood });
            let mut ppm = format!("P6 {w} {h} 255\n").into_bytes();
            for y in 0..h {
                for x in 0..w {
                    ppm.extend(canvas.pixel(x, y).unwrap_or(NIGHT));
                }
            }
            std::fs::write(dir.join(format!("{name}.ppm")), ppm).unwrap();
        }
    }
}
