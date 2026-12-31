//! Screen drawing (macroquad). Kept thin: all decisions live in `app`, `hud`, `layout`.

use crate::app::{
    BrowserRow, GameMenuItem, GameUi, LobbyFocus, MAIN_ITEMS, REBIND_ROWS, SETTINGS_ITEMS, Screen,
    SettingsItem, compatible,
};
use crate::gfx::{Gfx, rgb};
use crate::hud;
use crate::input::{Bind, key_name};
use crate::layout::{Rect as LRect, hud_icon_slots, menu_items, ui_scale};
use crate::lobby_ui::{self, LabelCtx};
use crate::palette::{TEAM_COLORS, color_name, color_rgb};
use crate::runtime::Runtime;
use bg_client_core::NetStats;
use bg_sim::World;
use macroquad::prelude::*;
use std::time::Instant;

const BG: Color = Color::new(0.08, 0.09, 0.13, 1.0);
const PANEL: Color = Color::new(0.0, 0.0, 0.0, 0.55);
const ACCENT: Color = Color::new(1.0, 0.75, 0.1, 1.0);
const DIM: Color = Color::new(0.7, 0.7, 0.75, 1.0);

type Line = (String, Option<String>);

fn panel(r: LRect) {
    draw_rectangle(r.x, r.y, r.w, r.h, PANEL);
}

fn title(g: &Gfx, text: &str, ui: f32) {
    g.text_centered(text, screen_width() / 2.0, 70.0 * ui, 48.0 * ui, ACCENT);
}

fn hint(g: &Gfx, text: &str, ui: f32) {
    g.text_centered(
        text,
        screen_width() / 2.0,
        screen_height() - 16.0 * ui,
        16.0 * ui,
        DIM,
    );
}

/// Vertical menu; scrolls so the selection stays visible.
fn draw_menu(g: &Gfx, lines: &[Line], sel: usize, area: LRect, ui: f32) {
    let item_h = 34.0 * ui;
    let gap = 4.0 * ui;
    let fit = ((area.h + gap) / (item_h + gap)).floor().max(1.0) as usize;
    let first = if lines.len() <= fit {
        0
    } else {
        sel.saturating_sub(fit / 2).min(lines.len() - fit)
    };
    let shown = &lines[first..lines.len().min(first + fit)];
    let w = area.w.min(720.0 * ui);
    let rects = menu_items(area, shown.len(), w, item_h, gap);
    for (i, ((label, value), r)) in shown.iter().zip(rects).enumerate() {
        let selected = first + i == sel;
        draw_rectangle(
            r.x,
            r.y,
            r.w,
            r.h,
            if selected {
                Color::new(1.0, 0.75, 0.1, 0.25)
            } else {
                PANEL
            },
        );
        if selected {
            draw_rectangle_lines(r.x, r.y, r.w, r.h, 2.0, ACCENT);
        }
        let size = 20.0 * ui;
        let ty = r.y + r.h * 0.68;
        g.text(
            label,
            r.x + 14.0 * ui,
            ty,
            size,
            if selected { WHITE } else { DIM },
        );
        if let Some(v) = value {
            let shown = if selected {
                format!("< {v} >")
            } else {
                v.clone()
            };
            let (tw, _) = g.measure(&shown, size);
            g.text(&shown, r.x + r.w - tw - 14.0 * ui, ty, size, WHITE);
        }
    }
    if first > 0 {
        g.text_centered(
            "...",
            area.x + area.w / 2.0,
            area.y + 8.0 * ui,
            18.0 * ui,
            DIM,
        );
    }
}

pub fn draw(rt: &mut Runtime, now: Instant) {
    clear_background(BG);
    let ui = ui_scale(screen_height());
    let (sw, sh) = (screen_width(), screen_height());
    let content = LRect::new(0.0, 110.0 * ui, sw, sh - 150.0 * ui);
    let screen = rt.app.screen.clone();
    match &screen {
        Screen::MainMenu { sel } => {
            title(&rt.gfx, "BOMBERGUY", ui);
            let lines: Vec<Line> = MAIN_ITEMS
                .iter()
                .map(|m| (m.label().to_string(), None))
                .collect();
            draw_menu(&rt.gfx, &lines, *sel, content, ui);
            hint(
                &rt.gfx,
                "Arrows/WASD/D-pad: move   Enter/Space/South: select   Esc/East: back   F11: fullscreen",
                ui,
            );
        }
        Screen::Browser(b) => {
            title(&rt.gfx, "Join LAN game", ui);
            let lines: Vec<Line> = b
                .rows()
                .iter()
                .map(|r| match r {
                    BrowserRow::Server(i) => {
                        let (addr, info) = &b.servers[*i];
                        let state = if info.in_match { "in match" } else { "lobby" };
                        let warn = if compatible(info) {
                            ""
                        } else {
                            "  [version mismatch]"
                        };
                        (
                            format!("{}{warn}", info.name),
                            Some(format!(
                                "{}/{}  {state}  {}",
                                info.players,
                                info.max_players,
                                addr.ip()
                            )),
                        )
                    }
                    BrowserRow::Manual => {
                        let cursor = if b.editing && (get_time() * 2.0) as i64 % 2 == 0 {
                            "_"
                        } else {
                            ""
                        };
                        (
                            "Manual address".into(),
                            Some(format!("{}{cursor}", b.manual)),
                        )
                    }
                    BrowserRow::Spectate => (
                        "Join as spectator".into(),
                        Some(if b.spectate { "On" } else { "Off" }.into()),
                    ),
                    BrowserRow::Back => ("Back".into(), None),
                })
                .collect();
            draw_menu(&rt.gfx, &lines, b.sel, content, ui);
            let msg = match &b.error {
                Some(e) => e.clone(),
                None if b.servers.is_empty() => "Searching for servers on the LAN...".into(),
                None => format!("{} server(s) found", b.servers.len()),
            };
            rt.gfx
                .text_centered(&msg, sw / 2.0, 100.0 * ui, 18.0 * ui, DIM);
            hint(
                &rt.gfx,
                "Enter on Manual address to type ip[:port], Enter again to connect",
                ui,
            );
        }
        Screen::Settings(s) => {
            title(&rt.gfx, "Settings", ui);
            let st = &rt.app.settings;
            let p = &st.profiles[s.profile.min(3)];
            let pct = |v: u8| Some(format!("{v}%"));
            let onoff = |b: bool| Some(if b { "On" } else { "Off" }.to_string());
            let lines: Vec<Line> = SETTINGS_ITEMS
                .iter()
                .map(|i| match i {
                    SettingsItem::Profile => {
                        ("Local player".into(), Some(format!("{}", s.profile + 1)))
                    }
                    SettingsItem::Name => {
                        let cursor = if s.editing_name { "_" } else { "" };
                        ("Name".into(), Some(format!("{}{cursor}", p.name)))
                    }
                    SettingsItem::Skin => (
                        "Skin".into(),
                        Some(
                            rt.gfx
                                .manifest
                                .skins
                                .get(p.skin as usize)
                                .cloned()
                                .unwrap_or_default(),
                        ),
                    ),
                    SettingsItem::Color => ("Color".into(), Some(color_name(p.color).into())),
                    SettingsItem::Master => ("Master volume".into(), pct(st.master_volume)),
                    SettingsItem::Sfx => ("Effects volume".into(), pct(st.sfx_volume)),
                    SettingsItem::Music => ("Music volume".into(), pct(st.music_volume)),
                    SettingsItem::Fullscreen => ("Fullscreen".into(), onoff(st.fullscreen)),
                    SettingsItem::IntegerScaling => {
                        ("Integer scaling".into(), onoff(st.integer_scaling))
                    }
                    SettingsItem::NetStats => {
                        ("Show net stats (F3)".into(), onoff(st.show_net_stats))
                    }
                    SettingsItem::NameTags => ("Name tags".into(), onoff(st.name_tags)),
                    SettingsItem::ScreenShake => ("Screen shake".into(), onoff(st.screen_shake)),
                    SettingsItem::PracticeBots => {
                        ("Practice bots".into(), Some(st.practice_bots.to_string()))
                    }
                    SettingsItem::Controls => ("Controls...".into(), None),
                    SettingsItem::Back => ("Back".into(), None),
                })
                .collect();
            draw_menu(&rt.gfx, &lines, s.sel, content, ui);
            // Preview of the selected profile.
            let size = 64.0 * ui;
            rt.gfx.player_icon(
                p.skin,
                p.color,
                sw - size - 40.0 * ui,
                120.0 * ui,
                size,
                1.0,
            );
        }
        Screen::Rebind(r) => {
            title(&rt.gfx, "Controls", ui);
            let st = &rt.app.settings;
            let mut lines: Vec<Line> = Vec::with_capacity(REBIND_ROWS);
            for (li, layout) in [("Keyboard A", &st.keys_a), ("Keyboard B", &st.keys_b)] {
                for a in Bind::ALL {
                    lines.push((
                        format!("{li}: {}", a.label()),
                        Some(key_name(layout.get(a)).into()),
                    ));
                }
            }
            lines.push(("Reset to defaults".into(), None));
            lines.push(("Back".into(), None));
            if r.waiting {
                lines[r.sel].1 = Some("press a key...".into());
            }
            draw_menu(&rt.gfx, &lines, r.sel, content, ui);
            hint(
                &rt.gfx,
                "Gamepads: D-pad/left stick move, South = bomb, East = action",
                ui,
            );
        }
        Screen::Replays(r) => {
            title(&rt.gfx, "Replays", ui);
            let mut lines: Vec<Line> = r
                .files
                .iter()
                .map(|f| {
                    (
                        f.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        None,
                    )
                })
                .collect();
            lines.push(("Back".into(), None));
            draw_menu(&rt.gfx, &lines, r.sel, content, ui);
            if r.files.is_empty() {
                rt.gfx.text_centered(
                    "No replays in ./replays",
                    sw / 2.0,
                    100.0 * ui,
                    18.0 * ui,
                    DIM,
                );
            }
        }
        Screen::ReplayView(v) => draw_replay(rt, v, ui),
        Screen::Connecting { label } => {
            title(&rt.gfx, "BOMBERGUY", ui);
            rt.gfx
                .text_centered(label, sw / 2.0, sh / 2.0, 28.0 * ui, WHITE);
            hint(&rt.gfx, "Esc to cancel", ui);
        }
        Screen::Lobby(l) => draw_lobby(rt, l, ui),
        Screen::InGame(g) => draw_game(rt, g, now, ui),
        Screen::VersionMismatch {
            message,
            server_build,
            download_url,
        } => {
            title(&rt.gfx, "Version mismatch", ui);
            let cx = sw / 2.0;
            let mut y = sh * 0.35;
            for line in wrap(message, 70) {
                rt.gfx.text_centered(&line, cx, y, 20.0 * ui, WHITE);
                y += 28.0 * ui;
            }
            y += 10.0 * ui;
            rt.gfx.text_centered(
                &format!("Server build: {server_build}"),
                cx,
                y,
                18.0 * ui,
                DIM,
            );
            y += 26.0 * ui;
            rt.gfx.text_centered(
                &format!("Your build:   {}", bg_proto::BUILD_ID),
                cx,
                y,
                18.0 * ui,
                DIM,
            );
            y += 50.0 * ui;
            match download_url {
                Some(url) => {
                    rt.gfx.text_centered(
                        "Download the matching client from:",
                        cx,
                        y,
                        20.0 * ui,
                        WHITE,
                    );
                    rt.gfx
                        .text_centered(url, cx, y + 40.0 * ui, 32.0 * ui, ACCENT);
                }
                None => rt.gfx.text_centered(
                    "Ask the host for the matching client build.",
                    cx,
                    y,
                    20.0 * ui,
                    WHITE,
                ),
            }
            hint(&rt.gfx, "Enter/Esc: back", ui);
        }
        Screen::Message { title: t, text } => {
            title(&rt.gfx, t, ui);
            let mut y = sh * 0.4;
            for line in wrap(text, 70) {
                rt.gfx.text_centered(&line, sw / 2.0, y, 22.0 * ui, WHITE);
                y += 30.0 * ui;
            }
            hint(&rt.gfx, "Enter/Esc: back", ui);
        }
    }
    if rt.app.show_stats
        && let Some(c) = &rt.client
    {
        draw_stats(&rt.gfx, &c.stats(), ui);
    }
}

/// Greedy word wrap at `cols` characters.
pub fn wrap(text: &str, cols: usize) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > cols {
                out.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        out.push(line);
    }
    out
}

fn draw_stats(g: &Gfx, s: &NetStats, ui: f32) {
    let lines = [
        format!("rtt {:.1} ms", s.rtt_ms),
        format!(
            "lead {:.1} (target {:.1})",
            s.lead_ticks, s.target_lead_ticks
        ),
        format!("prediction {} ticks", s.prediction_ticks),
        format!("clock x{:.3}", s.clock_rate),
        format!(
            "frames {}  late inputs {}",
            s.frames_received, s.late_inputs
        ),
        format!("resyncs {}  desyncs {}", s.resyncs, s.desyncs),
        format!(
            "bad pkts {}  bad msgs {}",
            s.garbage_packets, s.bad_messages
        ),
        format!("fps {}", get_fps()),
    ];
    let lh = 16.0 * ui;
    let w = 260.0 * ui;
    let x = screen_width() - w - 8.0;
    let y = screen_height() - lines.len() as f32 * lh - 16.0;
    draw_rectangle(
        x - 6.0,
        y - lh,
        w + 12.0,
        lines.len() as f32 * lh + 12.0,
        Color::new(0.0, 0.0, 0.0, 0.7),
    );
    for (i, l) in lines.iter().enumerate() {
        g.text(l, x, y + i as f32 * lh, 14.0 * ui, GREEN);
    }
}

fn draw_lobby(rt: &mut Runtime, l: &crate::app::LobbyUi, ui: f32) {
    let (sw, sh) = (screen_width(), screen_height());
    let Some(s) = rt.app.session.clone() else {
        return;
    };
    let Some(lobby) = s.lobby.clone() else {
        title(&rt.gfx, "Lobby", ui);
        rt.gfx
            .text_centered("Waiting for lobby...", sw / 2.0, sh / 2.0, 24.0 * ui, WHITE);
        return;
    };
    rt.gfx
        .text(&lobby.server_name, 20.0 * ui, 40.0 * ui, 32.0 * ui, ACCENT);
    let phase = match lobby.phase {
        bg_proto::LobbyPhase::Lobby => "Lobby".to_string(),
        bg_proto::LobbyPhase::InMatch { round } => format!("Match in progress (round {round})"),
    };
    rt.gfx.text(&phase, 20.0 * ui, 66.0 * ui, 18.0 * ui, DIM);
    if let Some(line) = crate::app::host_address_line(&s) {
        let w = rt.gfx.measure(&line, 18.0 * ui).0;
        rt.gfx
            .text(&line, sw - w - 20.0 * ui, 66.0 * ui, 18.0 * ui, ACCENT);
    }

    // Left: players.
    let left = LRect::new(16.0 * ui, 84.0 * ui, sw * 0.32, sh * 0.62);
    panel(left);
    let mut y = left.y + 26.0 * ui;
    let lh = 24.0 * ui;
    let x = left.x + 10.0 * ui;
    for c in &lobby.clients {
        let mut tags = Vec::new();
        if c.is_host {
            tags.push("HOST");
        }
        if c.spectator {
            tags.push("SPEC");
        }
        if c.ready {
            tags.push("READY");
        }
        if c.reconnecting {
            tags.push("RECONNECTING");
        }
        let me = Some(c.id) == s.client_id;
        let head = format!(
            "{}#{}  {}ms  {}",
            if me { "> " } else { "" },
            c.id,
            c.ping_ms,
            tags.join(" ")
        );
        rt.gfx
            .text(&head, x, y, 15.0 * ui, if me { ACCENT } else { DIM });
        y += lh * 0.9;
        for p in &c.players {
            rt.gfx.player_icon(
                p.info.skin,
                p.info.color,
                x + 6.0 * ui,
                y - 18.0 * ui,
                20.0 * ui,
                1.0,
            );
            let team = p
                .info
                .team
                .map(|t| format!("  [team {}]", t + 1))
                .unwrap_or_default();
            rt.gfx.text(
                &format!("{}{team}", p.info.name),
                x + 32.0 * ui,
                y,
                18.0 * ui,
                WHITE,
            );
            y += lh;
        }
        if y > left.y + left.h - lh {
            break;
        }
    }
    for b in &lobby.bots {
        if y > left.y + left.h - lh {
            break;
        }
        rt.gfx.text(
            &format!(
                "BOT {} ({})",
                b.name,
                lobby_ui::difficulty_label(b.difficulty)
            ),
            x,
            y,
            17.0 * ui,
            DIM,
        );
        y += lh;
    }

    // Local players.
    let lp = LRect::new(
        left.x,
        left.y + left.h + 8.0 * ui,
        left.w,
        sh - left.y - left.h - 40.0 * ui,
    );
    panel(lp);
    let mut y = lp.y + 22.0 * ui;
    rt.gfx
        .text("Local players", lp.x + 10.0 * ui, y, 17.0 * ui, ACCENT);
    y += 22.0 * ui;
    for (i, d) in s.locals.iter().enumerate() {
        let name = &rt.app.settings.profiles[i.min(3)].name;
        rt.gfx.text(
            &format!("{}. {name}  ({})", i + 1, d.label()),
            lp.x + 10.0 * ui,
            y,
            16.0 * ui,
            WHITE,
        );
        y += 20.0 * ui;
    }
    if s.locals.len() < bg_proto::MAX_LOCAL_PLAYERS && !s.spectator {
        rt.gfx.text(
            "Press BOMB on another keyboard layout or gamepad to join, ACTION to leave",
            lp.x + 10.0 * ui,
            y,
            13.0 * ui,
            DIM,
        );
    }

    // Middle/right: menu.
    let items = lobby_ui::items(s.is_host, s.locals.len(), &lobby.settings);
    let ctx = LabelCtx {
        lobby: &lobby,
        ready: s.ready,
        spectator: s.spectator,
        teams: &s.teams,
    };
    let lines: Vec<Line> = items.iter().map(|i| lobby_ui::label(*i, &ctx)).collect();
    let menu_area = LRect::new(
        left.x + left.w + 16.0 * ui,
        84.0 * ui,
        sw - left.w - 48.0 * ui,
        sh * 0.6,
    );
    let sel = if l.focus == LobbyFocus::Menu {
        l.sel
    } else {
        usize::MAX
    };
    draw_menu(
        &rt.gfx,
        &lines,
        sel.min(lines.len().saturating_sub(1)),
        menu_area,
        ui,
    );

    // Chat.
    let chat = LRect::new(
        menu_area.x,
        menu_area.y + menu_area.h + 8.0 * ui,
        menu_area.w,
        sh - menu_area.y - menu_area.h - 40.0 * ui,
    );
    panel(chat);
    let lh = 18.0 * ui;
    let max_lines = ((chat.h - 30.0 * ui) / lh).max(1.0) as usize;
    let start = s.chat.len().saturating_sub(max_lines);
    for (i, (from, text)) in s.chat[start..].iter().enumerate() {
        let line = if from.is_empty() {
            format!("* {text}")
        } else {
            format!("{from}: {text}")
        };
        rt.gfx.text(
            &line,
            chat.x + 8.0 * ui,
            chat.y + (i as f32 + 1.0) * lh,
            15.0 * ui,
            if from.is_empty() { DIM } else { WHITE },
        );
    }
    let input = if l.focus == LobbyFocus::Chat {
        format!("> {}_", l.chat_input)
    } else {
        "Tab: chat".into()
    };
    rt.gfx.text(
        &input,
        chat.x + 8.0 * ui,
        chat.y + chat.h - 8.0 * ui,
        16.0 * ui,
        ACCENT,
    );
    hint(
        &rt.gfx,
        "Up/Down: select   Left/Right/Enter: change   Tab: chat   Esc: leave",
        ui,
    );
}

fn draw_hud(rt: &mut Runtime, w: &World, bar: LRect, ui: f32) {
    panel(bar);
    let size = 18.0 * ui;
    rt.gfx.text(
        &hud::round_text(w),
        bar.x + 10.0 * ui,
        bar.y + bar.h * 0.6,
        size,
        WHITE,
    );
    let timer = hud::timer_text(w);
    let (tw, _) = rt.gfx.measure(&timer, size * 1.3);
    rt.gfx.text(
        &timer,
        bar.x + bar.w - tw - 12.0 * ui,
        bar.y + bar.h * 0.62,
        size * 1.3,
        ACCENT,
    );
    let players = hud::hud_players(w);
    let reserve = 230.0 * ui;
    let slots = hud_icon_slots(bar, players.len(), reserve, 150.0 * ui);
    for (p, r) in players.iter().zip(slots) {
        let icon = (r.h * 0.62).min(r.w * 0.6);
        let ix = r.x + (r.w - icon) / 2.0;
        let iy = r.y + 2.0;
        if let Some(t) = p.team {
            let c = TEAM_COLORS[t as usize % 4];
            draw_rectangle(r.x + 2.0, r.y + r.h - 4.0, r.w - 4.0, 3.0, rgb(c));
        }
        match p.state {
            hud::IconState::Ghost => rt.gfx.ghost_icon(ix, iy, icon),
            hud::IconState::Alive => rt.gfx.player_icon(0, p.color, ix, iy, icon, 1.0),
            hud::IconState::Dead | hud::IconState::Waiting => {
                rt.gfx.player_icon(0, p.color, ix, iy, icon, 0.35);
                if p.state == hud::IconState::Dead {
                    draw_line(ix, iy, ix + icon, iy + icon, 2.0, RED);
                    draw_line(ix + icon, iy, ix, iy + icon, 2.0, RED);
                }
            }
        }
        let score = format!("{}", p.score);
        rt.gfx.text_centered(
            &score,
            r.x + r.w / 2.0,
            r.y + r.h - 6.0,
            14.0 * ui,
            if p.connected { WHITE } else { GRAY },
        );
    }
}

fn draw_sidebar(rt: &mut Runtime, w: &World, r: LRect, ui: f32) {
    panel(r);
    let x = r.x + 12.0 * ui;
    let mut y = r.y + 34.0 * ui;
    rt.gfx.text("Scoreboard", x, y, 26.0 * ui, ACCENT);
    y += 30.0 * ui;
    rt.gfx
        .text("wins  K  D", r.x + r.w - 110.0 * ui, y, 14.0 * ui, DIM);
    y += 22.0 * ui;
    let lh = ((r.h - 120.0 * ui) / 20.0).clamp(18.0, 40.0 * ui);
    for p in hud::scoreboard(w) {
        if y > r.y + r.h - 10.0 {
            break;
        }
        let a = if p.state == hud::IconState::Alive {
            1.0
        } else {
            0.4
        };
        rt.gfx
            .player_icon(0, p.color, x, y - lh * 0.75, lh * 0.8, a);
        rt.gfx
            .text(&p.name, x + lh, y, 18.0 * ui, rgb(color_rgb(p.color)));
        rt.gfx.text(
            &format!("{:>3} {:>3} {:>3}", p.score, p.kills, p.deaths),
            r.x + r.w - 110.0 * ui,
            y,
            16.0 * ui,
            WHITE,
        );
        y += lh;
    }
}

fn draw_overlay_text(g: &Gfx, w: &World, area: LRect, ui: f32) {
    if let Some(t) = hud::overlay_text(w) {
        let size = if t.len() <= 3 { 120.0 } else { 52.0 } * ui;
        let cy = area.y + area.h / 2.0;
        g.text_centered(&t, area.x + area.w / 2.0 + 3.0, cy + 3.0, size, BLACK);
        g.text_centered(&t, area.x + area.w / 2.0, cy, size, ACCENT);
    }
}

fn draw_game(rt: &mut Runtime, g: &GameUi, now: Instant, ui: f32) {
    let (world, prev, confirmed, alpha) = match &rt.client {
        Some(c) => (
            c.predicted().or_else(|| c.confirmed()).cloned(),
            c.predicted_prev().cloned(),
            c.confirmed().cloned(),
            c.interp_alpha(now),
        ),
        None => (None, None, None, 1.0),
    };
    let Some(world) = world else {
        rt.gfx.text_centered(
            "Waiting for match state...",
            screen_width() / 2.0,
            screen_height() / 2.0,
            24.0 * ui,
            WHITE,
        );
        return;
    };
    let gl = rt.draw_world(
        &world,
        prev.as_ref(),
        confirmed.as_ref(),
        alpha,
        g.projector,
    );
    let status = confirmed.as_ref().unwrap_or(&world);
    draw_hud(rt, status, gl.hud_top, ui);
    if let Some(sb) = gl.sidebar {
        draw_sidebar(rt, status, sb, ui);
    }
    draw_overlay_text(&rt.gfx, status, gl.map_area, ui);
    let Some(s) = rt.app.session.clone() else {
        return;
    };
    if s.reconnecting {
        rt.gfx.text_centered(
            "Connection lost - reconnecting...",
            gl.map_area.x + gl.map_area.w / 2.0,
            gl.map_area.y + 40.0 * ui,
            28.0 * ui,
            RED,
        );
    }
    if s.spectator || s.my_slots.is_empty() {
        rt.gfx.text(
            "Spectating",
            gl.map_area.x + 8.0,
            gl.map_area.y + gl.map_area.h - 8.0,
            16.0 * ui,
            DIM,
        );
    }
    // Recent chat.
    let lh = 18.0 * ui;
    let n = s.chat.len().min(5);
    let base = gl.map_area.y + gl.map_area.h - (n as f32 + 2.0) * lh;
    for (i, (from, text)) in s.chat[s.chat.len() - n..].iter().enumerate() {
        let line = if from.is_empty() {
            format!("* {text}")
        } else {
            format!("{from}: {text}")
        };
        let y = base + i as f32 * lh;
        let (tw, th) = rt.gfx.measure(&line, 15.0 * ui);
        draw_rectangle(
            gl.map_area.x + 4.0,
            y - th - 2.0,
            tw + 8.0,
            th + 6.0,
            Color::new(0.0, 0.0, 0.0, 0.4),
        );
        rt.gfx.text(&line, gl.map_area.x + 8.0, y, 15.0 * ui, WHITE);
    }
    if g.chat_open {
        let y = gl.map_area.y + gl.map_area.h - lh;
        draw_rectangle(
            gl.map_area.x + 4.0,
            y - lh,
            gl.map_area.w * 0.5,
            lh * 1.4,
            PANEL,
        );
        rt.gfx.text(
            &format!("> {}_", g.chat_input),
            gl.map_area.x + 8.0,
            y,
            16.0 * ui,
            ACCENT,
        );
    }
    if g.menu_open {
        let area = gl.map_area;
        draw_rectangle(
            area.x,
            area.y,
            area.w,
            area.h,
            Color::new(0.0, 0.0, 0.0, 0.5),
        );
        let lines: Vec<Line> = GameUi::menu_items(s.is_host)
            .iter()
            .map(|i| {
                (
                    match i {
                        GameMenuItem::Resume => "Resume",
                        GameMenuItem::ToggleProjector => "Toggle projector layout (F2)",
                        GameMenuItem::AbortRound => "Abort round (draw)",
                        GameMenuItem::EndMatch => "End match",
                        GameMenuItem::Leave => "Leave game",
                    }
                    .to_string(),
                    None,
                )
            })
            .collect();
        draw_menu(&rt.gfx, &lines, g.menu_sel, area, ui);
    }
    if let Some(res) = &g.result {
        let area = gl.map_area;
        let w = area.w.min(640.0 * ui);
        let r = LRect::new(
            area.x + (area.w - w) / 2.0,
            area.y + area.h * 0.12,
            w,
            area.h * 0.76,
        );
        draw_rectangle(r.x, r.y, r.w, r.h, Color::new(0.0, 0.0, 0.0, 0.8));
        rt.gfx.text_centered(
            &format!("{}!", hud::outcome_text(status, &res.outcome)),
            r.x + r.w / 2.0,
            r.y + 50.0 * ui,
            40.0 * ui,
            ACCENT,
        );
        let mut y = r.y + 90.0 * ui;
        rt.gfx.text(
            "Player                 Wins  Kills Deaths Suicides",
            r.x + 20.0 * ui,
            y,
            15.0 * ui,
            DIM,
        );
        let mut rows = res.players.clone();
        rows.sort_by(|a, b| b.2.cmp(&a.2).then(b.3.cmp(&a.3)));
        for (name, _slot, wins, k, d, su) in rows {
            y += 22.0 * ui;
            if y > r.y + r.h - 40.0 * ui {
                break;
            }
            let line = format!("{name:<22} {wins:>4} {k:>6} {d:>6} {su:>8}");
            rt.gfx.text(&line, r.x + 20.0 * ui, y, 16.0 * ui, WHITE);
        }
        let msg = if g.back_to_lobby {
            "Press Enter to return to the lobby"
        } else {
            "Waiting for the server..."
        };
        rt.gfx
            .text_centered(msg, r.x + r.w / 2.0, r.y + r.h - 16.0 * ui, 18.0 * ui, DIM);
    }
}

fn draw_replay(rt: &mut Runtime, v: &crate::app::ReplayViewUi, ui: f32) {
    let Some(r) = &rt.replay else {
        rt.gfx.text_centered(
            "Loading replay...",
            screen_width() / 2.0,
            screen_height() / 2.0,
            24.0 * ui,
            WHITE,
        );
        return;
    };
    let world = r.player.world().clone();
    let prev = r.prev.clone();
    let last = r.player.last_tick();
    let header = r.player.header().server_name.clone();
    let gl = rt.draw_world(&world, prev.as_ref(), None, v.alpha(), false);
    draw_hud(rt, &world, gl.hud_top, ui);
    draw_overlay_text(&rt.gfx, &world, gl.map_area, ui);
    // Progress bar.
    let (sw, sh) = (screen_width(), screen_height());
    let bar = LRect::new(20.0 * ui, sh - 40.0 * ui, sw - 40.0 * ui, 10.0 * ui);
    draw_rectangle(bar.x, bar.y, bar.w, bar.h, Color::new(1.0, 1.0, 1.0, 0.2));
    let f = if last == 0 {
        0.0
    } else {
        world.tick as f32 / last as f32
    };
    draw_rectangle(bar.x, bar.y, bar.w * f.clamp(0.0, 1.0), bar.h, ACCENT);
    let t = |ticks: u32| crate::anim::format_mmss(ticks / bg_sim::TICK_HZ);
    let state = if v.playing { "Playing" } else { "Paused" };
    let info = format!(
        "{header}   {} / {}   {state}  x{}",
        t(world.tick),
        t(last),
        v.speed()
    );
    rt.gfx
        .text(&info, bar.x, bar.y - 8.0 * ui, 16.0 * ui, WHITE);
    hint(
        &rt.gfx,
        "Enter: play/pause  Left/Right: -/+5 s  PgDn/PgUp: -/+30 s  Up/Down: speed  Esc: back",
        ui,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_words() {
        assert_eq!(wrap("aa bb cc", 5), vec!["aa bb", "cc"]);
        assert!(wrap("", 5).is_empty());
        assert_eq!(wrap("x\ny", 5), vec!["x", "y"]);
    }

    #[test]
    fn main_menu_has_practice_first() {
        assert_eq!(MAIN_ITEMS[0], crate::app::MainItem::Practice);
    }
}
