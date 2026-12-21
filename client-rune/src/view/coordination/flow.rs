//! Longest dependency depth is the column. The first node belongs to
//! the commander, even if the plan starts several assignments together.
use super::*;
use rune::{LineCap, Path, Shape};

fn levels(tasks: &[Value]) -> Vec<usize> {
    let mut level = vec![0; tasks.len() + 1];
    for (i, task) in tasks.iter().enumerate() {
        let depth = deps(task)
            .filter(|&j| j < i)
            .map(|j| level[j + 1])
            .max()
            .unwrap_or(0);
        level[i + 1] = depth + 1;
    }
    level
}

fn edge(a: [f32; 2], b: [f32; 2], vertical: bool, skip: bool, cell: f32) -> Path {
    let ([x, y], [u, v]) = (a, b);
    let mut path = Path::new().move_to(a);
    if vertical {
        let side = if u < x { -1.0 } else { 1.0 };
        // Bend out before the two lines of text below each avatar.
        let reach = cell.min(168.) * 0.6;
        if (x - u).abs() < 1.0 {
            path = path.cubic_to([x + reach, y], [u + reach, v], b);
        } else {
            path = path.cubic_to([x + side * reach, y], [u, v - 68.0], b);
        }
    } else if skip {
        // A link spanning stages uses the gutter above the other nodes.
        path = path
            .cubic_to([x + 45.0, y], [x + 45.0, 8.0], [x + 62.0, 8.0])
            .line_to([u - 62.0, 8.0])
            .cubic_to([u - 45.0, 8.0], [u - 45.0, v], b);
    } else {
        let m = (x + u) / 2.0;
        path = path.cubic_to([m, y], [m, v], b);
        let angle = (2.0 * (v - y)).atan2(u - x);
        for turn in [-0.68_f32, 0.68] {
            let (sin, cos) = (angle + turn).sin_cos();
            let center = [m, (y + v) * 0.5];
            path = path
                .move_to(center)
                .line_to([m - 5.0 * cos, center[1] - 5.0 * sin]);
        }
    }
    path
}

pub(super) fn graph(s: &State, k: &Kit, p: &Value, width: f32) -> El {
    let tasks = p.list("tasks");
    let stage = levels(tasks);
    let columns = 1 + stage.iter().max().unwrap_or(&0);
    let mut sizes = vec![0; columns];
    for &j in &stage {
        sizes[j] += 1;
    }
    let rows = *sizes.iter().max().unwrap_or(&1);
    let vertical = width < 520.0;
    let diameter = if vertical { 40.0 } else { 52.0 };
    let spacing = if vertical { 102.0 } else { 125.0 };
    let across = if vertical { rows } else { columns };
    let down = if vertical { columns } else { rows };
    let cell = (width / across as f32)
        .floor()
        .max(if vertical { 106.0 } else { 136.0 });
    let w = cell * across as f32;
    let h = spacing * down as f32;
    let mut slots = vec![0; columns];
    let points = stage
        .iter()
        .map(|&j| {
            let pos = (slots[j] as f32 + 0.5) / sizes[j] as f32;
            slots[j] += 1;
            if vertical {
                [w * pos, spacing * j as f32 + 29.0]
            } else {
                [
                    cell * (j as f32 + 0.5),
                    h * 0.5 + spacing * (pos - 0.5) * sizes[j] as f32 - 18.0,
                ]
            }
        })
        .collect::<Vec<_>>();
    let mut shape = Shape::new();
    for (i, task) in tasks.iter().enumerate() {
        let parents = deps(task).filter(|&j| j < i).map(|j| j + 1);
        for from in parents.chain(task.list("depends_on").is_empty().then_some(0)) {
            let path = edge(
                points[from],
                points[i + 1],
                vertical,
                stage[i + 1] > stage[from] + 1,
                cell,
            );
            let ink = match task["status"].as_str() {
                Some("running") => k.c.bg_accent,
                Some("completed") => k.c.success.fg,
                _ => k.c.text_muted.alpha(0.52),
            };
            shape = shape.stroke_path(&path, 1.5, LineCap::Round, ink)
        }
    }
    let graph = el()
        .size(w, h)
        .min_w(w)
        .key("coord-graph")
        .child(
            rune::canvas(shape)
                .size(w, h)
                .absolute(0.0, 0.0)
                .inert()
                .a11y_hidden(),
        )
        .children(points.into_iter().enumerate().map(|(i, [x, y])| {
            let task = i.checked_sub(1).and_then(|j| tasks.get(j));
            let bot = member(s, task.map_or(&p["commander"], |t| &t["bot_id"]));
            let name = bot_name(bot);
            let assignment = task.map_or_else(|| tr("指挥官"), |t| title(t).to_owned());
            let ink = match task.and_then(|t| t["status"].as_str()) {
                _ if task.is_none() => k.c.bg_accent,
                Some("completed") => k.c.success.fg,
                Some("running") => k.c.bg_accent,
                Some("failed" | "cancelled") => theme::danger(k),
                _ => theme::separator(k),
            };
            let label_width = if vertical {
                cell.min(168.) * 0.76
            } else {
                cell - 8.0
            };
            let node = col()
                .key(format!("coord-node-{i}"))
                .absolute(x - cell * 0.5 + 3.0, y - diameter * 0.5)
                .w(cell - 6.0)
                .gap(2.0)
                .items_center()
                .child(
                    el().size(diameter, diameter)
                        .radius(radius::PILL)
                        .center()
                        .fill(theme::face_fill(k))
                        .border(1.5, ink)
                        .child(crate::art::avatar(s, bot, diameter - 8.0, k.dark)),
                )
                .child(
                    text(name)
                        .font(font(k, 13.0, 600.0))
                        .color(k.c.text_base)
                        .max_w(label_width)
                        .max_lines(1),
                )
                .child(
                    caption(k, &assignment)
                        .max_w(label_width)
                        .help_when_truncated(&assignment),
                );
            if let Some(idx) = i.checked_sub(1) {
                node.role("button")
                    .label(format!("{name} · {assignment}"))
                    .focusable(true)
                    .focus_halo(k, radius::MD)
                    .radius(radius::MD)
                    .hover(theme::hover_fill(k))
                    .on_press(move |s: &mut State| inspect(s, idx))
            } else {
                node
            }
        }));
    row()
        .key("coord-graph-scroll")
        .label(tr("分工图"))
        .w_full()
        .min_h(h)
        .radius(radius::MD)
        .fill(theme::well_fill(k))
        .scroll_x()
        .on_mount(move |_: &mut State, tx| {
            if vertical && w > width {
                tx.scroll_to_x("coord-graph-scroll", (w - width) * 0.5);
            }
        })
        .child(graph)
}
