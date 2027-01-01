use super::*;
use eframe::egui::epaint::CubicBezierShape;

pub(super) struct Cable<'a> {
    pub source: &'a TrackView,
    pub output: &'a ConnectionView,
    pub handle: Pos2,
    bounds: Rect,
    path: Vec<Pos2>,
}

impl Cable<'_> {
    fn distance(&self, at: Pos2) -> f32 {
        let handle = self.handle.distance(at);
        if handle < 7. {
            return handle - 7.;
        }
        self.path.windows(2).fold(f32::INFINITY, |best, w| {
            let edge = w[1] - w[0];
            let t = (at - w[0]).dot(edge) / edge.length_sq().max(f32::EPSILON);
            best.min(at.distance(w[0] + edge * t.clamp(0., 1.)))
        })
    }

    pub(super) fn draw(self, p: &Painter, scale: f32, selected: bool, hover: bool) {
        let s = scale.clamp(0.65, 1.4);
        let color = if hover {
            WHITE
        } else if selected {
            CABLE
        } else {
            blend(BG, CABLE, 0.61)
        };
        let weight = if hover || selected { 2.6 } else { 1.8 };
        p.add(Shape::line(self.path, Stroke::new(weight * s, color)));
        let tip = self.handle;
        let size = 5. * s;
        if hover {
            p.circle_filled(tip, size + 3., BG);
            p.circle_stroke(tip, size + 3., Stroke::new(1_f32, color));
        }
        p.add(Shape::convex_polygon(
            vec![
                tip + vec2(size, 0.),
                tip + vec2(-size * 0.75, size),
                tip - vec2(size * 0.75, size),
            ],
            color,
            Stroke::NONE,
        ));
    }
}

pub(super) fn pick<'a>(
    cables: &[Cable<'a>],
    at: Pos2,
) -> Option<(&'a TrackView, &'a ConnectionView)> {
    cables
        .iter()
        .filter(|c| c.bounds.contains(at))
        .map(|c| (c, c.distance(at)))
        .filter(|(_, d)| *d < 5.5)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(c, _)| (c.source, c.output))
}

pub(super) fn all<'a>(d: &'a Pages, nodes: &BTreeMap<&str, Rect>, scale: f32) -> Vec<Cable<'a>> {
    let mut cables = Vec::new();
    for source in d.view.routing_tracks() {
        let port = nodes[source.id.as_str()].right_center();
        let mut outputs: Vec<_> = source
            .outputs
            .iter()
            .filter_map(|o| Some((o, nodes.get(o.bus.as_str())?.left_center())))
            .collect();
        outputs.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
        let count = outputs.len() as f32;
        for (i, (output, dest)) in outputs.into_iter().enumerate() {
            let y = (i as f32 - (count - 1.) * 0.5) * (76. / count).min(21.);
            let handle = port + vec2(36., y) * scale;
            let dx = vec2(16., 0.) * scale;
            let mut path = segment([port, port + dx, handle - dx, handle]);
            path.extend(tail(nodes, handle, dest, scale).into_iter().skip(1));
            cables.push(Cable {
                source,
                output,
                handle,
                bounds: Rect::from_points(&path).expand(7.),
                path,
            });
        }
    }
    cables
}

fn segment(points: [Pos2; 4]) -> Vec<Pos2> {
    CubicBezierShape::from_points_stroke(points, false, Color32::TRANSPARENT, Stroke::NONE)
        .flatten(Some(0.25))
}

pub(super) fn tail(nodes: &BTreeMap<&str, Rect>, a: Pos2, b: Pos2, scale: f32) -> Vec<Pos2> {
    let s = scale.clamp(0.65, 1.4);
    let h = ((b.x - a.x).abs() * 0.48).clamp(40. * scale, 185. * s);
    let bend = if a.x + 16. * s >= b.x && (a.y - b.y).abs() < 92. * scale {
        130. * scale
    } else {
        0.
    };
    let points = [a, a + vec2(h, bend), b + vec2(-h, bend), b];
    if b.x - a.x > 205. * scale {
        if let Some((u, v)) = bypass(nodes, points, scale) {
            let dx = vec2((u.x - a.x) * 0.52, 0.);
            let end = vec2((b.x - v.x) * 0.52, 0.);
            let mut path = segment([a, a + dx, u - dx, u]);
            path.extend(segment([v, v + end, b - end, b]));
            return path;
        }
    }
    segment(points)
}

/// Leave a gap around inserts that a long connection would otherwise cross.
fn bypass(nodes: &BTreeMap<&str, Rect>, path: [Pos2; 4], scale: f32) -> Option<(Pos2, Pos2)> {
    let mut obstacles = Vec::new();
    let mut left = path[3].x;
    let mut right = path[0].x;
    let mut blocked = false;
    for r in nodes
        .values()
        .filter(|r| r.left() > path[0].x && r.right() < path[3].x)
    {
        let gap = r.expand(10. * scale);
        blocked |= (1..20).any(|i| gap.contains(curve_point(path, i as f32 / 20.)));
        obstacles.push(gap);
        left = left.min(gap.left());
        right = right.max(gap.right());
    }
    if !blocked {
        return None;
    }
    let y = (path[0].y + path[3].y) * 0.5;
    let (mut above, mut below) = (y, y);
    obstacles.sort_by(|a, b| a.top().total_cmp(&b.top()));
    for r in &obstacles {
        if r.top() < below && below < r.bottom() {
            below = r.bottom();
        }
    }
    for r in obstacles.iter().rev() {
        if r.top() < above && above < r.bottom() {
            above = r.top();
        }
    }
    let clear = if y - above <= below - y { above } else { below };
    Some((pos2(left, clear), pos2(right, clear)))
}

fn curve_point([a, b, c, d]: [Pos2; 4], t: f32) -> Pos2 {
    let m = b.lerp(c, t);
    a.lerp(b, t).lerp(m, t).lerp(m.lerp(c.lerp(d, t), t), t)
}
