use std::fmt::Write;

use super::desktop::{self, Node};
use super::{registry, win};
use crate::{DesktopMode, Rect};

fn rect(r: Rect) -> String {
    format!(
        "({},{})-({},{}) {}x{}",
        r.x,
        r.y,
        r.right(),
        r.bottom(),
        r.width,
        r.height
    )
}

fn line(out: &mut String, indent: usize, node: &Node) {
    let _ = writeln!(
        out,
        "{:indent$}{:#x} {:<20} style={:#010x} ex={:#010x} visible={} rect={}",
        "",
        node.hwnd,
        node.class,
        node.style,
        node.ex_style,
        node.visible,
        rect(node.rect),
    );
}

pub(crate) fn dump() -> String {
    let _dpi = win::DpiScope::new();
    let snapshot = desktop::capture(true);
    let layer = desktop::discover(&snapshot);
    let mut out = String::new();
    let _ = writeln!(out, "as-wallpaper desktop dump");
    let _ = writeln!(out, "build: {}", win::build());
    let mode = match layer.map(|l| l.mode) {
        Some(DesktopMode::Raised) => "raised",
        Some(DesktopMode::Classic) => "classic",
        Some(DesktopMode::DesktopType | DesktopMode::DesktopLevel) => "not a Windows layer",
        None => "none (no Progman)",
    };
    let _ = writeln!(out, "mode: {mode}");
    let _ = writeln!(out, "remote session: {}", win::remote_session());
    if let Some(layer) = layer {
        let _ = writeln!(
            out,
            "layer: progman={:#x} defview={:#x} parent={:#x} workerw={} workerw_misordered={} ready={}",
            layer.progman,
            layer.defview,
            layer.parent,
            layer.workerw.map(|w| format!("{w:#x}")).unwrap_or_else(|| "none".into()),
            layer.workerw_misordered,
            layer.ready(),
        );
    }
    match &snapshot.progman {
        Some(progman) => {
            let _ = writeln!(out, "progman tree (top of z-order first):");
            line(&mut out, 2, progman);
            for child in &snapshot.progman_children {
                line(&mut out, 4, child);
                for grandchild in &child.children {
                    line(&mut out, 6, grandchild);
                }
            }
        }
        None => {
            let _ = writeln!(out, "progman: not found");
        }
    }
    let workers: Vec<_> = snapshot
        .top_level
        .iter()
        .filter(|t| t.node.class == "WorkerW")
        .collect();
    let visible = workers.iter().filter(|t| t.node.visible).count();
    let _ = writeln!(
        out,
        "top-level WorkerW: {} ({} visible)",
        workers.len(),
        visible
    );
    for t in snapshot
        .top_level
        .iter()
        .filter(|t| t.defview.is_some() || (t.node.visible && t.node.class == "WorkerW"))
    {
        line(&mut out, 2, &t.node);
    }
    let _ = writeln!(out, "host pid: {}", registry::host_pid());
    let entries = registry::entries();
    let _ = writeln!(out, "managed windows: {}", entries.len());
    for (hwnd, e) in entries {
        let s = &e.state;
        let _ = writeln!(
            out,
            "  {hwnd:#x} attached={} pending={} level={:?} parent={:#x} live_parent={:#x} rect={} scale={} monitor={}",
            s.attached,
            s.pending,
            s.level,
            e.parent,
            if win::is_window(hwnd) { win::parent(hwnd) } else { 0 },
            rect(s.rect),
            s.scale,
            s.monitor.as_deref().unwrap_or("-"),
        );
    }
    let monitors = win::monitors();
    let _ = writeln!(out, "monitors: {}", monitors.len());
    for m in monitors {
        let _ = writeln!(
            out,
            "  {} primary={} rect={} work={} scale={}",
            m.device,
            m.primary,
            rect(m.rect),
            rect(m.work_area),
            m.scale
        );
    }
    out
}
