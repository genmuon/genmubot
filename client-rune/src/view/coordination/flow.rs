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

fn arrow_tip(mut path: Path, tip: [f32; 2], angle: f32) -> Path {
    for turn in [-0.58_f32, 0.58] {
        let (sin, cos) = (angle + turn).sin_cos();
        path = path
            .move_to(tip)
            .line_to([tip[0] - 5.5 * cos, tip[1] - 5.5 * sin]);
    }
    path
}

fn edge(a: [f32; 2], b: [f32; 2], radius: f32, vertical: bool, skip: bool, cell: f32) -> Path {
    let ([x, y], [u, v]) = (a, b);
    if vertical {
        // Exit cleanly below the two-line node caption and land on the target avatar's top rim.
        let start = [x, (y + radius + 38.0).min(v - radius - 10.0)];
        let end = [u, v - radius - 4.0];
        let mut path = Path::new().move_to(start);
        if skip {
            let side = if u < x { -1.0 } else { 1.0 };
            let reach = cell.min(168.0) * 0.56;
            path = path.cubic_to(
                [start[0] + side * reach, start[1] + 12.0],
                [end[0] + side * reach, end[1] - 18.0],
                end,
            );
            let tangent = (18.0_f32).atan2(-side * reach);
            return arrow_tip(path, end, tangent);
        }
        let mid_y = (start[1] + end[1]) * 0.5;
        path = path.cubic_to([start[0], mid_y], [end[0], mid_y], end);
        return arrow_tip(path, end, std::f32::consts::FRAC_PI_2);
    }
    // Horizontal DAG: exit right rim of source avatar and land on left rim of target avatar.
    let start = [x + radius + 4.0, y];
    let end = [u - radius - 5.0, v];
    let mut path = Path::new().move_to(start);
    if skip {
        // A link spanning stages uses the clear gutter above intermediate nodes.
        path = path
            .cubic_to(
                [start[0] + 24.0, start[1]],
                [start[0] + 24.0, 10.0],
                [start[0] + 44.0, 10.0],
            )
            .line_to([(end[0] - 44.0).max(start[0] + 44.0), 10.0])
            .cubic_to([end[0] - 24.0, 10.0], [end[0] - 24.0, end[1]], end);
    } else {
        let m = (start[0] + end[0]) * 0.5;
        path = path.cubic_to([m, start[1]], [m, end[1]], end);
    }
    arrow_tip(path, end, 0.0)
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
    let diameter = if vertical { 40.0 } else { 48.0 };
    let spacing = if vertical { 116.0 } else { 118.0 };
    let across = if vertical { rows } else { columns };
    let down = if vertical { columns } else { rows };
    let cell = (width / across as f32)
        .floor()
        .max(if vertical { 108.0 } else { 136.0 });
    let w = cell * across as f32;
    let h = spacing * down as f32;
    let mut slots = vec![0; columns];
    let points = stage
        .iter()
        .map(|&j| {
            let pos = (slots[j] as f32 + 0.5) / sizes[j] as f32;
            slots[j] += 1;
            if vertical {
                [w * pos, spacing * j as f32 + 28.0]
            } else {
                [
                    cell * (j as f32 + 0.5),
                    h * 0.5 + spacing * (pos - 0.5) * sizes[j] as f32 - 16.0,
                ]
            }
        })
        .collect::<Vec<_>>();
    let disc_r = diameter * 0.5;
    let mut shape = Shape::new();
    for (i, task) in tasks.iter().enumerate() {
        let parents = deps(task).filter(|&j| j < i).map(|j| j + 1);
        for from in parents.chain(task.list("depends_on").is_empty().then_some(0)) {
            let path = edge(
                points[from],
                points[i + 1],
                disc_r,
                vertical,
                stage[i + 1] > stage[from] + 1,
                cell,
            );
            let ink = match task["status"].as_str() {
                Some("running") => theme::accent_line(k, k.c.bg_accent),
                Some("completed") => k.c.success.fg,
                _ => theme::control_line(k, k.c.text_muted.alpha(0.45)),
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
                _ if task.is_none() => theme::accent_line(k, k.c.bg_accent),
                Some("completed") => k.c.success.fg,
                Some("running") => theme::accent_line(k, k.c.bg_accent),
                Some("failed" | "cancelled") => theme::danger(k),
                _ => theme::separator(k),
            };
            let label_width = if vertical {
                cell.min(168.0) * 0.80
            } else {
                cell - 12.0
            };
            let node = col()
                .key(format!("coord-node-{i}"))
                .absolute(x - cell * 0.5 + 4.0, y - diameter * 0.5 - 4.0)
                .w(cell - 8.0)
                .py(4.0)
                .gap(3.0)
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
                        .max_lines(1)
                        .truncate(),
                )
                .child(
                    caption(k, &assignment)
                        .max_w(label_width)
                        .truncate()
                        .help_when_truncated(&assignment),
                );
            if let Some(idx) = i.checked_sub(1) {
                keeps_typing(node, crate::view::quota::PHONE)
                    .focus_return("coord-back")
                    .role("button")
                    .label(format!("{name}, {assignment}"))
                    .focusable(true)
                    .focus_halo(k, crate::theme::radius::XS)
                    .radius(crate::theme::radius::XS)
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
        .radius(crate::theme::radius::MD)
        .clip_rounded(crate::theme::radius::MD)
        .fill(theme::well_fill(k))
        .scroll_x()
        .on_mount(move |_: &mut State, tx| {
            if vertical && w > width {
                tx.scroll_to_x("coord-graph-scroll", (w - width) * 0.5);
            }
        })
        .child(graph)
}
