use std::path::Path;

use bilimusic_core::lyrics::{active_lyric_index, karaoke_lit_char_count};
use bilimusic_core::models::{
    DeckStyle, PlayMode, PlaybackStatus, QrPollStatus, Track, VisualizerMode,
};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, Paragraph, Wrap};

use crate::app::{
    AddToPlaylistModalState, App, DiscoverTab, LibraryTab, LocalSearchSource,
    NewPlaylistModalState, PlaylistPickerMode, RankingTab, RenamePlaylistModalState, SearchTab,
    SettingsField, SmsModalState, SmsStep, View, format_offset_ms,
};
use crate::cover_art::{render_cover_halfblock, render_cover_placeholder};
use crate::kitty_gfx::fit_centered_rect;
use crate::pixel_deck::{DECK_ASPECT_RATIO, render_pixel_deck_halfblock};
use crate::qr_widget::render_qr_halfblocks;
use crate::visualizer::{
    ThemeColors, VisualizerState, lerp_color, render_visualizer, theme_colors, theme_label,
    visualizer_mode_label,
};

pub const MIN_WIDTH: u16 = 40;
pub const MIN_HEIGHT: u16 = 12;

#[derive(Clone, Debug, Default)]
pub struct LayoutRegions {
    pub banner: Option<Rect>,
    pub toast: Option<Rect>,
    pub top_bar: Rect,
    pub brand_logo: Option<Rect>,
    pub account_pill: Option<Rect>,
    pub sidebar_items: Vec<(Rect, View)>,
    pub nav_icon_slots: Vec<(Rect, View)>,
    pub main_panel: Rect,
    pub home_left: Option<Rect>,
    pub home_center: Option<Rect>,
    pub home_right: Option<Rect>,
    pub home_lyrics_header: Option<Rect>,
    pub home_cover: Option<Rect>,
    pub home_deck: Option<Rect>,
    pub ctrl_mode: Option<Rect>,
    pub ctrl_prev: Option<Rect>,
    pub ctrl_play: Option<Rect>,
    pub ctrl_next: Option<Rect>,
    pub ctrl_mute: Option<Rect>,
    pub ctrl_queue: Option<Rect>,
    pub vol_icon_slot: Option<Rect>,
    pub queue_icon_slot: Option<Rect>,
    pub ctrl_like: Option<Rect>,
    pub panel_header: Option<Rect>,
    pub search_input: Option<Rect>,
    pub search_recent_area: Option<Rect>,
    pub search_hot_header: Option<Rect>,
    pub sub_header: Option<Rect>,
    pub discover_tab_hits: Vec<(Rect, DiscoverTab)>,
    pub deck_tab_hits: Vec<(Rect, DeckStyle)>,
    pub search_tab_hits: Vec<(Rect, SearchTab)>,
    pub library_tab_hits: Vec<(Rect, LibraryTab)>,
    pub ranking_tab_hits: Vec<(Rect, RankingTab)>,
    pub account_left: Option<Rect>,
    pub account_avatar: Option<Rect>,
    pub table_header: Option<Rect>,
    pub main_list: Rect,
    pub list_footer: Option<Rect>,
    pub list_scroll_offset: usize,
    pub list_item_height: u16,
    pub settings_row_map: Vec<Option<usize>>,
    pub settings_preview: Option<Rect>,
    pub settings_deck_preview: Option<Rect>,
    pub settings_hint: Option<Rect>,
    pub transport: Rect,
    pub transport_cover: Option<Rect>,
    pub seek_bar: Option<Rect>,
    pub mini_visualizer: Option<Rect>,
}

#[derive(Clone, Copy, Debug)]
enum SettingsDisplayRow {
    Section(&'static str),
    FieldTitle(usize),
    FieldDesc(usize),
    Divider,
}

fn build_settings_display_rows(spacious: bool) -> Vec<SettingsDisplayRow> {
    let mut rows = Vec::with_capacity(SettingsField::ALL.len() * 3 + 4);
    let mut last_section: Option<&'static str> = None;
    for (idx, field) in SettingsField::ALL.iter().enumerate() {
        let sec = field.section();
        if last_section != Some(sec) {
            rows.push(SettingsDisplayRow::Section(sec));
            last_section = Some(sec);
        }
        rows.push(SettingsDisplayRow::FieldTitle(idx));
        if spacious {
            rows.push(SettingsDisplayRow::FieldDesc(idx));
            rows.push(SettingsDisplayRow::Divider);
        }
    }
    rows
}

fn has_track_table_header(app: &App) -> bool {
    match app.view {
        View::Discover => false,
        View::Search => {
            if app.search_tab == SearchTab::Local {
                !app.local_search_matches().is_empty()
            } else if app.search_tab == SearchTab::Playlist {
                !app.search_loading
                    && (app.search_active_collection.is_some()
                        || !app.search_collections.is_empty())
            } else {
                !app.search_loading && !app.search_results.is_empty()
            }
        }
        View::Queue => !app.queue.is_empty(),
        View::Library => match app.library_tab {
            LibraryTab::Liked => !app.liked_loading && !app.liked_tracks.is_empty(),
            LibraryTab::Playlists => {
                app.playlist_active.is_some()
                    && !app.playlists_loading
                    && !app.playlist_tracks.is_empty()
            }
            LibraryTab::Favorites => {
                app.auth_status.logged_in
                    && app.fav_active_folder.is_some()
                    && !app.fav_loading
                    && !app.fav_items.is_empty()
            }
            LibraryTab::History => !app.history_loading && !app.history_tracks.is_empty(),
            LibraryTab::Collections => {
                !app.saved_collections_loading
                    && (app.saved_collection_active.is_some() || !app.saved_collections.is_empty())
            }
        },
        View::Pages | View::Account | View::Settings | View::Lyrics => false,
    }
}

pub fn compute_layout(area: Rect, app: &App) -> LayoutRegions {
    let mut regions = LayoutRegions::default();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        return regions;
    }

    let mut constraints = Vec::new();
    let mut banner_idx = None;
    if !app.connected {
        banner_idx = Some(constraints.len());
        constraints.push(Constraint::Length(1));
    }
    let top_idx = constraints.len();
    constraints.push(Constraint::Length(2));
    let body_idx = constraints.len();
    constraints.push(Constraint::Min(6));
    let footer_height = if area.height < 16 {
        2
    } else if app.view == View::Discover {
        3
    } else {
        4
    };
    let footer_idx = constraints.len();
    constraints.push(Constraint::Length(footer_height));

    let vchunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    if let Some(i) = banner_idx {
        regions.banner = Some(vchunks[i]);
    }
    let top_bar = vchunks[top_idx];
    let body = vchunks[body_idx];
    let transport = vchunks[footer_idx];
    regions.top_bar = top_bar;
    regions.transport = transport;
    regions.main_panel = body;

    // Top navigation bar hitboxes: mini TV logo + BILI MUSIC + 4 dynamic icon pills (Plan B) + account pill.
    if top_bar.height >= 1 && top_bar.width >= 30 {
        let nav_y = top_bar.y;
        let brand_w: u16 = 16;
        regions.brand_logo = Some(Rect::new(top_bar.x + 1, nav_y, 2, 1));

        let acc_text = if app.auth_status.logged_in {
            if top_bar.width >= 102 {
                format!(
                    " ● {} · 在线 ",
                    truncate_to_width(
                        app.auth_status.username.as_deref().unwrap_or("已登录"),
                        12
                    )
                )
            } else {
                " ● 已登录 ".to_string()
            }
        } else if top_bar.width >= 96 {
            " ○ 游客 · 登录 ".to_string()
        } else {
            " ○ 登录 ".to_string()
        };
        let acc_w = Line::from(acc_text.as_str()).width() as u16;
        let acc_x = top_bar.x + top_bar.width.saturating_sub(acc_w + 1);
        if acc_x > top_bar.x + brand_w {
            regions.account_pill = Some(Rect::new(acc_x, nav_y, acc_w, 1));
        }

        let nav_limit_x = regions
            .account_pill
            .map(|r| r.x.saturating_sub(1))
            .unwrap_or(top_bar.x + top_bar.width);
        let mut cur_x = top_bar.x + brand_w;
        for &v in &View::ALL {
            let active = app.view == v;
            let w: u16 = if active {
                // " " + 2-col icon + " " + label + " "
                (1 + 2 + 1 + Line::from(v.label()).width() + 1) as u16
            } else {
                // " " + 2-col icon + " "
                4
            };
            if cur_x + w <= nav_limit_x {
                regions
                    .sidebar_items
                    .push((Rect::new(cur_x, nav_y, w, 1), v));
                regions
                    .nav_icon_slots
                    .push((Rect::new(cur_x + 1, nav_y, 2, 1), v));
                cur_x = cur_x.saturating_add(w + 1);
            }
        }

        // Place toast inline inside the empty gap between the last nav tab and the account pill
        // so showing/hiding notifications never shifts or shrinks the vertical layout.
        if app.toast.is_some() {
            let gap_start = cur_x.saturating_add(1);
            let gap_end = nav_limit_x.saturating_sub(1);
            if gap_end > gap_start + 8 {
                regions.toast = Some(Rect::new(gap_start, nav_y, gap_end - gap_start, 1));
            } else {
                let half = top_bar.width / 2;
                regions.toast = Some(Rect::new(
                    top_bar.x + half,
                    nav_y,
                    top_bar.width.saturating_sub(half),
                    1,
                ));
            }
        }
    }

    // Home 3-column dashboard vs full-width rounded sub-pages.
    if app.view == View::Discover {
        if body.width >= 100 {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Percentage(29),
                    Constraint::Length(1),
                    Constraint::Percentage(42),
                    Constraint::Length(1),
                    Constraint::Percentage(29),
                ])
                .split(body);
            regions.home_left = Some(cols[0]);
            regions.home_center = Some(cols[2]);
            regions.home_right = Some(cols[4]);
            regions.home_lyrics_header = Some(Rect::new(
                cols[4].x + 1,
                cols[4].y,
                12.min(cols[4].width.saturating_sub(2)),
                1,
            ));
        } else if body.width >= 74 {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Percentage(38),
                    Constraint::Length(1),
                    Constraint::Percentage(62),
                ])
                .split(body);
            regions.home_left = Some(cols[0]);
            regions.home_center = Some(cols[2]);
        } else {
            regions.home_center = Some(body);
        }

        // Left panel: Rich Now Playing card (aspect-matched cover + extended track metadata)
        // + Up Next / Toplist / Region numbered list.
        if let Some(left_box) = regions.home_left {
            let inner = Block::default().borders(Borders::ALL).inner(left_box);
            let padded = if inner.width > 2 {
                Rect::new(inner.x + 1, inner.y, inner.width - 2, inner.height)
            } else {
                inner
            };
            let (now_h, cover_h): (u16, u16) = if padded.height >= 24 {
                (9, 5)
            } else if padded.height >= 18 {
                (8, 5)
            } else if padded.height >= 11 {
                (5, 4)
            } else {
                (0, 0)
            };
            let mut y = padded.y + u16::from(padded.height >= 14);
            if now_h > 0 {
                if padded.width >= 24 && cover_h >= 4 {
                    let cover_w = if cover_h >= 5 {
                        if padded.width >= 38 {
                            14
                        } else if padded.width >= 32 {
                            12
                        } else {
                            10
                        }
                    } else if padded.width >= 30 {
                        10
                    } else {
                        8
                    };
                    regions.home_cover = Some(Rect::new(padded.x, y, cover_w, cover_h));
                    let btn_x = padded.x + cover_w + 2;
                    let btn_y = y + cover_h.saturating_sub(1);
                    if btn_x + 8 <= padded.x + padded.width {
                        regions.ctrl_like = Some(Rect::new(btn_x, btn_y, 8, 1));
                    }
                }
                y = y.saturating_add(now_h);
            }
            if y < padded.y + padded.height {
                let hdr = Rect::new(padded.x, y, padded.width, 1);
                regions.sub_header = Some(hdr);
                let mut cx = hdr.x;
                for &tab in &DiscoverTab::ALL {
                    let label = format!(" {} ", tab.label());
                    let w = Line::from(label.as_str()).width() as u16;
                    if cx + w <= hdr.x + hdr.width {
                        regions
                            .discover_tab_hits
                            .push((Rect::new(cx, hdr.y, w, 1), tab));
                    }
                    cx = cx.saturating_add(w + 1);
                }
                y = y.saturating_add(1 + u16::from(y + 2 < padded.y + padded.height));
            }
            let list_h = (padded.y + padded.height).saturating_sub(y);
            if list_h > 0 {
                regions.main_list = Rect::new(padded.x, y, padded.width, list_h);
            }
        }

        // Center panel: 16-bit Pixel Deck Stage (Vinyl / Cassette / CD) + progress bar + controls.
        if let Some(center_box) = regions.home_center {
            let inner = Block::default().borders(Borders::ALL).inner(center_box);
            let padded = if inner.width > 2 {
                Rect::new(inner.x + 1, inner.y, inner.width - 2, inner.height)
            } else {
                inner
            };
            if padded.height >= 5 && padded.width >= 16 {
                let cchunks = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([
                        Constraint::Min(2),    // 16-bit pixel deck stage
                        Constraint::Length(1), // progress bar
                        Constraint::Length(2), // centered transport controls
                    ])
                    .split(padded);
                regions.home_deck = Some(cchunks[0]);

                let prog = cchunks[1];
                if prog.width > 18 {
                    regions.seek_bar = Some(Rect::new(prog.x + 6, prog.y, prog.width - 13, 1));
                } else if prog.width > 4 {
                    regions.seek_bar = Some(prog);
                }

                // Centered control button hitboxes on row 1 of controls area:
                // [ ⇄ ] │ ◀◀ [ ❚❚ ] ▶▶ │ [vol 2col] ▮▮▮▮▮▮▮▮▯▯ 100% │ [queue 4col]
                let ctrl = cchunks[2];
                let cy = ctrl.y + if ctrl.height >= 2 { 1 } else { 0 };
                let show_vol = ctrl.width >= 50;
                let show_queue = ctrl.width >= 26;
                let mode_w = Line::from(format!(" {} ", play_mode_icon(app.playback.play_mode)))
                    .width() as u16;
                let queue_w: u16 = 4; // " " + 2-col icon + " "
                let vol_w: u16 = if show_vol { 21 } else { 0 }; // " │ " (3) + 2-col icon + " " (1) + 10 bars + " 100%" (5)
                let queue_part_w: u16 = if show_queue { 3 + queue_w } else { 0 };
                let total_w = mode_w + 3 + 4 + 1 + 4 + 1 + 4 + vol_w + queue_part_w;
                let sx = ctrl.x + ctrl.width.saturating_sub(total_w) / 2;
                regions.ctrl_mode = Some(Rect::new(sx, cy, mode_w, 1));
                let px = sx + mode_w + 3;
                regions.ctrl_prev = Some(Rect::new(px, cy, 4, 1));
                regions.ctrl_play = Some(Rect::new(px + 5, cy, 4, 1));
                regions.ctrl_next = Some(Rect::new(px + 10, cy, 4, 1));
                let mut cx = px + 14;
                if show_vol {
                    regions.vol_icon_slot = Some(Rect::new(cx + 3, cy, 2, 1));
                    regions.ctrl_mute = Some(Rect::new(cx + 3, cy, 18, 1));
                    cx += 21;
                }
                if show_queue {
                    regions.ctrl_queue = Some(Rect::new(cx + 3, cy, queue_w, 1));
                    regions.queue_icon_slot = Some(Rect::new(cx + 4, cy, 2, 1));
                }
            } else if padded.height >= 2 {
                regions.home_deck = Some(padded);
            }
        }
    } else {
        // Non-Home pages live inside a rounded full-width panel.
        let panel_inner = Block::default().borders(Borders::ALL).inner(body);
        let main_inner = if panel_inner.width > 2 && panel_inner.height > 0 {
            Rect::new(
                panel_inner.x + 1,
                panel_inner.y,
                panel_inner.width - 2,
                panel_inner.height,
            )
        } else {
            panel_inner
        };

        match app.view {
            View::Discover => {}
            View::Search => {
                if main_inner.height >= 6 {
                    if app.search_showing_hot_tracks() {
                        let show_recent = !app.recent_searches.is_empty() && main_inner.height >= 10;
                        let show_footer = main_inner.height >= 9;
                        let mut cs = vec![Constraint::Length(3), Constraint::Length(1)];
                        let recent_idx = show_recent.then(|| {
                            let i = cs.len();
                            cs.push(Constraint::Length(2));
                            i
                        });
                        // 1-row breathing gap before section title when tall enough
                        if main_inner.height >= 12 {
                            cs.push(Constraint::Length(1));
                        }
                        let hot_hdr_idx = cs.len();
                        cs.push(Constraint::Length(1));
                        if main_inner.height >= 10 {
                            cs.push(Constraint::Length(1));
                        }
                        let list_idx = cs.len();
                        cs.push(Constraint::Min(1));
                        let ft_idx = show_footer.then(|| {
                            let i = cs.len();
                            cs.push(Constraint::Length(1));
                            i
                        });
                        let chunks = Layout::default()
                            .direction(Direction::Vertical)
                            .constraints(cs)
                            .split(main_inner);
                        regions.search_input = Some(chunks[0]);
                        regions.sub_header = Some(chunks[1]);
                        if let Some(i) = recent_idx {
                            regions.search_recent_area = Some(Rect::new(
                                chunks[i].x,
                                chunks[i].y,
                                chunks[i].width,
                                1,
                            ));
                        }
                        regions.search_hot_header = Some(chunks[hot_hdr_idx]);
                        regions.main_list = chunks[list_idx];
                        if let Some(i) = ft_idx {
                            regions.list_footer = Some(chunks[i]);
                        }
                    } else {
                        let show_th = has_track_table_header(app);
                        let has_rows = if app.search_tab == SearchTab::Local {
                            !app.local_search_matches().is_empty()
                        } else if app.search_tab == SearchTab::Playlist {
                            app.search_active_collection.is_some()
                                || !app.search_collections.is_empty()
                        } else {
                            !app.search_results.is_empty()
                        };
                        let show_footer = has_rows && main_inner.height >= 8;
                        let mut cs = vec![Constraint::Length(3), Constraint::Length(1)];
                        let th_idx = show_th.then(|| {
                            let i = cs.len();
                            cs.push(Constraint::Length(1));
                            i
                        });
                        if main_inner.height >= 9 {
                            cs.push(Constraint::Length(1));
                        }
                        let list_idx = cs.len();
                        cs.push(Constraint::Min(1));
                        let ft_idx = show_footer.then(|| {
                            let i = cs.len();
                            cs.push(Constraint::Length(1));
                            i
                        });
                        let chunks = Layout::default()
                            .direction(Direction::Vertical)
                            .constraints(cs)
                            .split(main_inner);
                        regions.search_input = Some(chunks[0]);
                        regions.sub_header = Some(chunks[1]);
                        if let Some(i) = th_idx {
                            regions.table_header = Some(chunks[i]);
                        }
                        regions.main_list = chunks[list_idx];
                        if let Some(i) = ft_idx {
                            regions.list_footer = Some(chunks[i]);
                        }
                    }

                    if let Some(hdr) = regions.sub_header {
                        let mut cur_x = hdr.x;
                        for &tab in &SearchTab::ALL {
                            let label = format!(" {} ", tab.label());
                            let w = Line::from(label.as_str()).width() as u16;
                            if cur_x + w <= hdr.x + hdr.width {
                                regions
                                    .search_tab_hits
                                    .push((Rect::new(cur_x, hdr.y, w, 1), tab));
                            }
                            cur_x = cur_x.saturating_add(w + 1);
                        }
                    }
                } else {
                    regions.main_list = main_inner;
                }
            }
            View::Library => {
                if main_inner.height >= 3 {
                    let show_th = has_track_table_header(app) && main_inner.height >= 4;
                    let show_footer = main_inner.height >= 5;
                    let mut cs = vec![Constraint::Length(1)];
                    let th_idx = show_th.then(|| {
                        let i = cs.len();
                        cs.push(Constraint::Length(1));
                        i
                    });
                    if main_inner.height >= 6 {
                        cs.push(Constraint::Length(1));
                    }
                    let list_idx = cs.len();
                    cs.push(Constraint::Min(1));
                    let ft_idx = show_footer.then(|| {
                        let i = cs.len();
                        cs.push(Constraint::Length(1));
                        i
                    });
                    let chunks = Layout::default()
                        .direction(Direction::Vertical)
                        .constraints(cs)
                        .split(main_inner);
                    regions.sub_header = Some(chunks[0]);
                    if let Some(i) = th_idx {
                        regions.table_header = Some(chunks[i]);
                    }
                    regions.main_list = chunks[list_idx];
                    if let Some(i) = ft_idx {
                        regions.list_footer = Some(chunks[i]);
                    }

                    if let Some(hdr) = regions.sub_header {
                        let mut cur_x = hdr.x;
                        for &tab in &LibraryTab::ALL {
                            let label = format!(" {} ", tab.label());
                            let w = Line::from(label.as_str()).width() as u16;
                            if cur_x + w <= hdr.x + hdr.width {
                                regions
                                    .library_tab_hits
                                    .push((Rect::new(cur_x, hdr.y, w, 1), tab));
                            }
                            cur_x = cur_x.saturating_add(w + 1);
                        }
                    }
                } else {
                    regions.main_list = main_inner;
                }
            }
            View::Queue | View::Pages => {
                if main_inner.height >= 3 {
                    let show_th = has_track_table_header(app) && main_inner.height >= 4;
                    let show_footer = main_inner.height >= 5;
                    let mut cs = vec![Constraint::Length(1)];
                    let th_idx = show_th.then(|| {
                        let i = cs.len();
                        cs.push(Constraint::Length(1));
                        i
                    });
                    if main_inner.height >= 6 {
                        cs.push(Constraint::Length(1));
                    }
                    let list_idx = cs.len();
                    cs.push(Constraint::Min(1));
                    let ft_idx = show_footer.then(|| {
                        let i = cs.len();
                        cs.push(Constraint::Length(1));
                        i
                    });
                    let chunks = Layout::default()
                        .direction(Direction::Vertical)
                        .constraints(cs)
                        .split(main_inner);
                    regions.panel_header = Some(chunks[0]);
                    if let Some(i) = th_idx {
                        regions.table_header = Some(chunks[i]);
                    }
                    regions.main_list = chunks[list_idx];
                    if let Some(i) = ft_idx {
                        regions.list_footer = Some(chunks[i]);
                    }
                } else {
                    regions.main_list = main_inner;
                }
            }
            View::Lyrics => {
                regions.main_list = main_inner;
            }
            View::Account => {
                if main_inner.height >= 4 {
                    let body_area = if main_inner.height >= 12 {
                        Rect::new(
                            main_inner.x,
                            main_inner.y + 1,
                            main_inner.width,
                            main_inner.height.saturating_sub(1),
                        )
                    } else {
                        main_inner
                    };
                    let right_area = if body_area.width >= 76 && body_area.height >= 12 {
                        let h = Layout::default()
                            .direction(Direction::Horizontal)
                            .constraints([
                                Constraint::Percentage(35),
                                Constraint::Length(2),
                                Constraint::Percentage(65),
                            ])
                            .split(body_area);
                        regions.account_left = Some(h[0]);
                        // Full 4-row-tall 1:1 visual square avatar inside the snug 12×4 corner-bracket frame
                        if h[0].width >= 28 && h[0].height >= 24 {
                            regions.account_avatar = Some(Rect::new(h[0].x + 3, h[0].y + 2, 10, 4));
                        }
                        h[2]
                    } else if body_area.height >= 12 {
                        let stacked = Layout::default()
                            .direction(Direction::Vertical)
                            .constraints([Constraint::Length(7), Constraint::Min(4)])
                            .split(body_area);
                        regions.account_left = Some(stacked[0]);
                        stacked[1]
                    } else {
                        regions.account_left = Some(body_area);
                        Rect::default()
                    };

                    if right_area.height >= 5 && right_area.width >= 20 {
                        let show_footer = right_area.height >= 8;
                        let mut rcs = vec![
                            Constraint::Length(1), // RankingTab pills + 30s note
                            Constraint::Length(1), // breathing gap
                            Constraint::Length(1), // table header (# 曲目/UP主 | 统计 次数)
                            Constraint::Length(1), // header underline
                        ];
                        let list_i = rcs.len();
                        rcs.push(Constraint::Min(1));
                        let ft_i = show_footer.then(|| {
                            let i = rcs.len();
                            rcs.push(Constraint::Length(1));
                            i
                        });
                        let rchunks = Layout::default()
                            .direction(Direction::Vertical)
                            .constraints(rcs)
                            .split(right_area);
                        regions.sub_header = Some(rchunks[0]);
                        regions.table_header = Some(Rect::new(
                            rchunks[2].x,
                            rchunks[2].y,
                            rchunks[2].width,
                            2,
                        ));
                        regions.main_list = rchunks[list_i];
                        if let Some(i) = ft_i {
                            regions.list_footer = Some(rchunks[i]);
                        }
                        let mut cx = rchunks[0].x;
                        for &tab in &RankingTab::ALL {
                            let label = format!(" {} ", tab.label());
                            let w = Line::from(label.as_str()).width() as u16;
                            if cx + w <= rchunks[0].x + rchunks[0].width {
                                regions
                                    .ranking_tab_hits
                                    .push((Rect::new(cx, rchunks[0].y, w, 1), tab));
                            }
                            cx = cx.saturating_add(w + 1);
                        }
                    } else {
                        regions.main_list = right_area;
                    }
                } else {
                    regions.main_list = main_inner;
                }
            }
            View::Settings => {
                if main_inner.height >= 4 {
                    let has_gap = main_inner.height >= 8;
                    let mut cs = vec![Constraint::Length(1)];
                    if has_gap {
                        cs.push(Constraint::Length(1));
                    }
                    let body_i = cs.len();
                    cs.push(Constraint::Min(1));
                    let hint_i = cs.len();
                    cs.push(Constraint::Length(1));
                    let v = Layout::default()
                        .direction(Direction::Vertical)
                        .constraints(cs)
                        .split(main_inner);
                    regions.panel_header = Some(v[0]);
                    regions.settings_hint = Some(v[hint_i]);

                    if area.width >= 95 && v[body_i].width >= 60 {
                        let h = Layout::default()
                            .direction(Direction::Horizontal)
                            .constraints([
                                Constraint::Percentage(55),
                                Constraint::Length(2),
                                Constraint::Percentage(45),
                            ])
                            .split(v[body_i]);
                        regions.main_list = h[0];
                        regions.settings_preview = Some(h[2]);
                        if h[2].width >= 22 && h[2].height >= 12 {
                            let card_area = Rect::new(
                                h[2].x + 1,
                                h[2].y,
                                h[2].width.saturating_sub(1),
                                h[2].height,
                            );
                            let p_inner = Block::default().borders(Borders::ALL).inner(card_area);
                            if p_inner.width >= 12 && p_inner.height >= 10 {
                                let pchunks = Layout::default()
                                    .direction(Direction::Vertical)
                                    .constraints([
                                        Constraint::Length(1),
                                        Constraint::Length(1),
                                        Constraint::Length(1),
                                        Constraint::Length(2),
                                        Constraint::Min(4),
                                        Constraint::Length(3),
                                    ])
                                    .split(p_inner);
                                regions.settings_deck_preview = Some(pchunks[4]);
                            }
                        }
                    } else {
                        regions.main_list = v[body_i];
                    }
                } else {
                    regions.main_list = main_inner;
                }
            }
        }

        // Slim seek bar + clickable icon-only play mode + font-independent volume & queue icons on non-Home pages.
        let ft_inner = Block::default().borders(Borders::ALL).inner(transport);
        if ft_inner.height >= 2 && ft_inner.width > 24 {
            let mode_str = format!(" {} ", play_mode_icon(app.playback.play_mode));
            let mode_w = Line::from(mode_str.as_str()).width() as u16;
            let vol_w: u16 = 2 + 1 + 4; // 2-col icon + " " + ("静音" or "100%")
            let queue_w: u16 = 4; // " " + 2-col icon + " "
            let right_w = 6 + 2 + mode_w + 2 + vol_w + 2 + queue_w; // "-00:00" + "  " + mode + "  " + vol + "  " + queue
            let sx = ft_inner.x + 1 + 6;
            let sw = ft_inner.width.saturating_sub(2 + 6 + 1 + right_w);
            if sw >= 6 {
                regions.seek_bar = Some(Rect::new(sx, ft_inner.y, sw, 1));
                let rx = sx + sw + 1;
                let mode_x = rx + 6 + 2;
                let vol_x = mode_x + mode_w + 2;
                let queue_x = vol_x + vol_w + 2;
                regions.ctrl_mode = Some(Rect::new(mode_x, ft_inner.y, mode_w, 1));
                regions.vol_icon_slot = Some(Rect::new(vol_x, ft_inner.y, 2, 1));
                regions.ctrl_mute = Some(Rect::new(vol_x, ft_inner.y, vol_w, 1));
                regions.ctrl_queue = Some(Rect::new(queue_x, ft_inner.y, queue_w, 1));
                regions.queue_icon_slot = Some(Rect::new(queue_x + 1, ft_inner.y, 2, 1));
            }
        }
    }

    // Compute list card stride, scroll offset, and display-row -> field map for Settings.
    regions.list_item_height = match app.view {
        View::Settings | View::Lyrics => 1,
        View::Discover | View::Search | View::Library | View::Queue | View::Pages | View::Account => {
            if regions.main_list.height >= 6 {
                3
            } else {
                1
            }
        }
    };

    let visible_rows = regions.main_list.height as usize;
    if visible_rows > 0 {
        if app.view == View::Settings {
            let spacious = visible_rows >= 16;
            let display_rows = build_settings_display_rows(spacious);
            let sel_display = display_rows
                .iter()
                .position(|r| matches!(r, SettingsDisplayRow::FieldTitle(i) if *i == app.settings_selected))
                .unwrap_or(0);
            let card_end = if spacious {
                (sel_display + 2).min(display_rows.len().saturating_sub(1))
            } else {
                sel_display
            };
            if card_end >= visible_rows {
                regions.list_scroll_offset = card_end + 1 - visible_rows;
            }
            regions.settings_row_map = display_rows
                .iter()
                .skip(regions.list_scroll_offset)
                .take(visible_rows)
                .map(|r| match r {
                    SettingsDisplayRow::Section(_) | SettingsDisplayRow::Divider => None,
                    SettingsDisplayRow::FieldTitle(i) | SettingsDisplayRow::FieldDesc(i) => {
                        Some(*i)
                    }
                })
                .collect();
        } else {
            let stride = regions.list_item_height.max(1) as usize;
            let visible_items = (visible_rows / stride).max(1);
            let sel = app.current_selected_index();
            if sel >= visible_items {
                regions.list_scroll_offset = sel + 1 - visible_items;
            }
        }
    }

    regions
}

pub fn render(frame: &mut Frame<'_>, app: &mut App) {
    let area = frame.area();
    let colors = theme_colors(app.active_palette());

    if !colors.native_ansi {
        frame.render_widget(
            Block::default().style(Style::default().bg(colors.surface).fg(colors.text)),
            area,
        );
    }

    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        render_tiny_terminal_prompt(frame, area, &colors);
        return;
    }

    if app.fullscreen_visualizer {
        render_fullscreen_visualizer(frame, area, app, &colors);
        return;
    }

    if app.lyrics_view_open {
        render_lyrics_view(frame, area, app, &colors);
        if app.help_open {
            render_help_overlay(frame, area, &colors);
        }
        return;
    }

    let regions = compute_layout(area, app);

    if let Some(banner_area) = regions.banner {
        render_reconnect_banner(frame, banner_area, &colors);
    }

    render_top_bar(frame, &regions, app, &colors);
    if let (Some(toast_area), Some(toast)) = (regions.toast, &app.toast) {
        render_toast(frame, toast_area, toast, &colors);
    }
    render_main_panel(frame, &regions, app, &colors);
    render_prototype_footer(frame, &regions, app, &colors);

    if let Some(sms) = &app.sms_modal {
        render_sms_modal(frame, area, sms, &colors);
    } else if let Some(modal) = &app.new_playlist_modal {
        render_new_playlist_modal(frame, area, modal, &colors);
    } else if let Some(modal) = &app.rename_playlist_modal {
        render_rename_playlist_modal(frame, area, modal, &colors);
    } else if let Some(modal) = &app.add_to_playlist_modal {
        render_add_to_playlist_modal(frame, area, modal, app, &colors);
    } else if let Some(qr) = &app.qr_modal {
        render_qr_modal(frame, area, qr, &colors);
    } else if app.queue_modal_open {
        render_queue_modal(frame, area, app, &colors);
    } else if app.help_open {
        render_help_overlay(frame, area, &colors);
    }
}

fn render_tiny_terminal_prompt(frame: &mut Frame<'_>, area: Rect, colors: &ThemeColors) {
    let text = vec![
        Line::from(Span::styled(
            "终端窗口太小",
            Style::default()
                .fg(colors.warning)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(format!("{}×{} → 至少需要 40×12", area.width, area.height)),
        Line::from(Span::styled(
            "请拉大终端窗口",
            Style::default().fg(colors.text_muted),
        )),
    ];
    let p = Paragraph::new(text)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true })
        .style(Style::default().fg(colors.text));
    let top_pad = area.height.saturating_sub(3) / 2;
    let rect = Rect::new(
        area.x,
        area.y + top_pad,
        area.width,
        area.height.saturating_sub(top_pad),
    );
    frame.render_widget(p, rect);
}

fn render_fullscreen_visualizer(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    colors: &ThemeColors,
) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(area);

    let track_label = app
        .playback
        .current_track
        .as_ref()
        .map(|t| format!("{} — {}", t.title, t.artist.name))
        .unwrap_or_else(|| "当前无播放曲目".into());
    let header = Line::from(vec![
        Span::styled(
            format!(" {} ", visualizer_mode_label(app.visualizer.mode)),
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("│ ", Style::default().fg(colors.border)),
        Span::styled(
            format!("{} ", theme_label(app.active_palette())),
            Style::default().fg(colors.text_secondary),
        ),
        Span::styled("│ ", Style::default().fg(colors.border)),
        Span::styled(track_label, Style::default().fg(colors.text)),
    ]);
    frame.render_widget(Paragraph::new(header), chunks[0]);

    render_visualizer(&app.visualizer, chunks[1], frame.buffer_mut());

    let footer = Paragraph::new(
        " [v/Esc] 退出全屏  [V] 切频谱  [c] 切主题  [空格] 播放/暂停  [n/p] 切歌  [q] 隐入后台 ",
    )
    .alignment(Alignment::Center)
    .style(Style::default().fg(colors.text_muted));
    frame.render_widget(footer, chunks[2]);
}

fn render_reconnect_banner(frame: &mut Frame<'_>, area: Rect, colors: &ThemeColors) {
    let banner = Paragraph::new(" ⟳ 正在重连后台服务... ")
        .alignment(Alignment::Center)
        .style(
            Style::default()
                .bg(colors.warning)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
        );
    frame.render_widget(banner, area);
}

fn render_toast(
    frame: &mut Frame<'_>,
    area: Rect,
    toast: &crate::app::Toast,
    colors: &ThemeColors,
) {
    if area.width < 4 || area.height == 0 {
        return;
    }
    let bg = if toast.is_error {
        colors.error
    } else {
        colors.active_bg
    };
    let fg = if toast.is_error {
        Color::Black
    } else {
        colors.accent
    };
    let text = format!(
        " {} ",
        truncate_to_width(&toast.message, area.width.saturating_sub(2) as usize)
    );
    let line = Line::from(Span::styled(
        text,
        Style::default().bg(bg).fg(fg).add_modifier(Modifier::BOLD),
    ));
    frame.render_widget(Paragraph::new(line).alignment(Alignment::Right), area);
}

fn render_lyrics_view(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &mut App,
    colors: &ThemeColors,
) {
    // Load cover art once for this frame (cached in CoverArtCache).
    let cover_cached = app
        .cover_path
        .clone()
        .and_then(|p| app.cover_art.get_or_load(Path::new(&p)).cloned());
    let dominant_accent = cover_cached
        .as_ref()
        .and_then(|c| c.dominant_color)
        .filter(|_| !colors.native_ansi);

    let has_banner = !app.connected;
    let has_toast = app.toast.is_some();
    let top_extra = u16::from(has_banner) + u16::from(has_toast);
    let is_wide = area.width >= 100 && area.height >= 16 + top_extra;

    let mut constraints = Vec::new();
    let banner_idx = has_banner.then(|| {
        let i = constraints.len();
        constraints.push(Constraint::Length(1));
        i
    });
    let toast_idx = has_toast.then(|| {
        let i = constraints.len();
        constraints.push(Constraint::Length(1));
        i
    });

    if is_wide {
        let body_h = area.height.saturating_sub(1 + top_extra);
        let upper_h = ((body_h as u32 * 58) / 100).max(8).min(body_h as u32) as u16;
        let vis_h = body_h.saturating_sub(upper_h);

        let upper_idx = constraints.len();
        constraints.push(Constraint::Length(upper_h));
        let vis_idx = constraints.len();
        constraints.push(Constraint::Length(vis_h));
        let footer_idx = constraints.len();
        constraints.push(Constraint::Length(1));

        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints(constraints)
            .split(area);

        if let Some(i) = banner_idx {
            render_reconnect_banner(frame, chunks[i], colors);
        }
        if let (Some(i), Some(toast)) = (toast_idx, &app.toast) {
            render_toast(frame, chunks[i], toast, colors);
        }

        let upper = chunks[upper_idx];
        let hsplit = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(34), Constraint::Min(40)])
            .split(upper);

        render_lyrics_cover_card(
            frame,
            hsplit[0],
            app,
            cover_cached.as_ref(),
            dominant_accent,
            colors,
        );
        render_centered_lyrics(frame, hsplit[1], app, dominant_accent, colors);
        render_visualizer(&app.visualizer, chunks[vis_idx], frame.buffer_mut());

        let footer_hint = " [l/Esc]返回 [t]翻译 [[/]]偏移 [V]频谱 [c]主题 [空格]播/停 [n/p]切歌 ";
        frame.render_widget(
            Paragraph::new(truncate_to_width(footer_hint, chunks[footer_idx].width as usize))
                .alignment(Alignment::Center)
                .style(Style::default().fg(colors.text_muted)),
            chunks[footer_idx],
        );
        return;
    }

    // Compact layout (width < 100 or short terminal)
    let show_progress = area.height >= 14 + top_extra;
    let body_h = area
        .height
        .saturating_sub(2 + top_extra + u16::from(show_progress));
    let lyrics_h = ((body_h as u32 * 58) / 100).max(3).min(body_h as u32) as u16;
    let vis_h = body_h.saturating_sub(lyrics_h);

    let header_idx = constraints.len();
    constraints.push(Constraint::Length(1));
    let prog_idx = show_progress.then(|| {
        let i = constraints.len();
        constraints.push(Constraint::Length(1));
        i
    });
    let lyrics_idx = constraints.len();
    constraints.push(Constraint::Length(lyrics_h));
    let vis_idx = constraints.len();
    constraints.push(Constraint::Length(vis_h));
    let footer_idx = constraints.len();
    constraints.push(Constraint::Length(1));

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    if let Some(i) = banner_idx {
        render_reconnect_banner(frame, chunks[i], colors);
    }
    if let (Some(i), Some(toast)) = (toast_idx, &app.toast) {
        render_toast(frame, chunks[i], toast, colors);
    }

    let header_area = chunks[header_idx];
    let (title_text, artist_text, liked_badge) = match &app.playback.current_track {
        Some(t) => (
            t.title.as_str(),
            t.artist.name.as_str(),
            if app.liked_keys.contains(&t.id) {
                " ♥"
            } else {
                ""
            },
        ),
        None => ("暂无播放曲目", "", ""),
    };
    let (source_label, offset_ms) = match &app.lyrics {
        Some(doc) if !doc.lines.is_empty() => (doc.source.as_str(), doc.offset_ms),
        _ => ("暂无歌词", app.lyrics.as_ref().map(|d| d.offset_ms).unwrap_or(0)),
    };
    let time_badge = format!(
        "{}/{}",
        format_ms(app.playback.position_ms),
        format_ms(app.playback.duration_ms),
    );
    let accent = dominant_accent.unwrap_or(colors.accent);
    let mut header_spans = vec![Span::styled(
        format!(" {title_text}"),
        Style::default()
            .fg(colors.text)
            .add_modifier(Modifier::BOLD),
    )];
    if !artist_text.is_empty() {
        header_spans.push(Span::styled(
            format!(" — {artist_text}"),
            Style::default().fg(colors.text_secondary),
        ));
    }
    if !liked_badge.is_empty() {
        header_spans.push(Span::styled(liked_badge, Style::default().fg(colors.accent)));
    }
    header_spans.push(Span::styled("  ", Style::default()));
    header_spans.push(Span::styled(
        format!("[{source_label}]"),
        Style::default().fg(accent),
    ));
    header_spans.push(Span::styled(
        format!(" 偏移 {} ", format_offset_ms(offset_ms)),
        Style::default().fg(colors.text_muted),
    ));
    header_spans.push(Span::styled(
        format!("│ {time_badge}"),
        Style::default().fg(colors.text_muted),
    ));
    frame.render_widget(Paragraph::new(Line::from(header_spans)), header_area);

    if let Some(i) = prog_idx {
        let pr = chunks[i];
        if pr.width > 4 {
            let bar_rect = Rect::new(pr.x + 1, pr.y, pr.width - 2, 1);
            render_seek_bar(
                frame.buffer_mut(),
                bar_rect,
                app.playback.position_ms,
                app.playback.duration_ms,
                colors,
            );
        }
    }

    render_centered_lyrics(frame, chunks[lyrics_idx], app, dominant_accent, colors);
    render_visualizer(&app.visualizer, chunks[vis_idx], frame.buffer_mut());

    let footer_hint = " [l/Esc]返回 [t]翻译 [[/]]偏移 [V]频谱 [c]主题 [空格]播/停 [n/p]切歌 ";
    let footer_text = truncate_to_width(footer_hint, chunks[footer_idx].width as usize);
    frame.render_widget(
        Paragraph::new(footer_text)
            .alignment(Alignment::Center)
            .style(Style::default().fg(colors.text_muted)),
        chunks[footer_idx],
    );
}

fn render_lyrics_cover_card(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    cover_cached: Option<&crate::cover_art::CachedCoverArt>,
    dominant_accent: Option<Color>,
    colors: &ThemeColors,
) {
    if area.width < 12 || area.height < 6 {
        return;
    }
    let card_area = Rect::new(
        area.x + 1,
        area.y,
        area.width.saturating_sub(2),
        area.height,
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border))
        .style(if colors.native_ansi {
            Style::default()
        } else {
            Style::default().bg(colors.surface)
        });
    let inner = block.inner(card_area);
    frame.render_widget(block, card_area);

    if inner.width < 6 || inner.height < 4 {
        return;
    }

    // Reserve 4 lines below cover art: title, artist, source/offset, progress bar.
    let meta_h = 4u16.min(inner.height.saturating_sub(2));
    let avail_cover_h = inner.height.saturating_sub(meta_h + 1);
    let cover_h = avail_cover_h.clamp(3, 12);
    let cover_w = (cover_h * 2).min(inner.width);
    let cover_x = inner.x + inner.width.saturating_sub(cover_w) / 2;
    let cover_rect = Rect::new(cover_x, inner.y, cover_w, cover_h);

    if let Some(cached) = cover_cached {
        render_cover_halfblock(cached.image.as_ref(), cover_rect, frame.buffer_mut());
    } else {
        render_cover_placeholder(cover_rect, frame.buffer_mut(), colors);
    }

    let meta_y = inner.y + cover_h + 1;
    let meta_h_rem = inner.y + inner.height - meta_y;
    if meta_h_rem == 0 {
        return;
    }

    let (title, artist, liked) = match &app.playback.current_track {
        Some(t) => (
            t.title.as_str(),
            t.artist.name.as_str(),
            app.liked_keys.contains(&t.id),
        ),
        None => ("暂无播放曲目", "", false),
    };
    let accent = dominant_accent.unwrap_or(colors.accent);

    // Row 0: Title
    let title_str = if liked {
        format!("{title} ♥")
    } else {
        title.to_string()
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_to_width(&title_str, inner.width as usize),
            Style::default()
                .fg(colors.text)
                .add_modifier(Modifier::BOLD),
        )))
        .alignment(Alignment::Center),
        Rect::new(inner.x, meta_y, inner.width, 1),
    );

    // Row 1: Artist
    if meta_h_rem >= 2 {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_to_width(artist, inner.width as usize),
                Style::default().fg(colors.text_secondary),
            )))
            .alignment(Alignment::Center),
            Rect::new(inner.x, meta_y + 1, inner.width, 1),
        );
    }

    // Row 2: Source + Offset badge
    if meta_h_rem >= 3 {
        let (src, off) = match &app.lyrics {
            Some(doc) if !doc.lines.is_empty() => (doc.source.as_str(), doc.offset_ms),
            _ => ("暂无歌词", app.lyrics.as_ref().map(|d| d.offset_ms).unwrap_or(0)),
        };
        let badge = Line::from(vec![
            Span::styled(format!("[{src}]"), Style::default().fg(accent)),
            Span::styled(
                format!(" 偏移 {}", format_offset_ms(off)),
                Style::default().fg(colors.text_muted),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(badge).alignment(Alignment::Center),
            Rect::new(inner.x, meta_y + 2, inner.width, 1),
        );
    }

    // Row 3: Thin progress bar with timestamps
    if meta_h_rem >= 4 {
        let pos_s = format_ms(app.playback.position_ms);
        let dur_s = format_ms(app.playback.duration_ms);
        let row_y = meta_y + 3;
        if inner.width > 14 {
            frame.render_widget(
                Paragraph::new(Span::styled(pos_s, Style::default().fg(colors.text_muted))),
                Rect::new(inner.x, row_y, 5, 1),
            );
            let bar_rect = Rect::new(inner.x + 6, row_y, inner.width - 12, 1);
            render_seek_bar(
                frame.buffer_mut(),
                bar_rect,
                app.playback.position_ms,
                app.playback.duration_ms,
                colors,
            );
            frame.render_widget(
                Paragraph::new(Span::styled(dur_s, Style::default().fg(colors.text_muted)))
                    .alignment(Alignment::Right),
                Rect::new(inner.x + inner.width - 5, row_y, 5, 1),
            );
        } else {
            render_seek_bar(
                frame.buffer_mut(),
                Rect::new(inner.x, row_y, inner.width, 1),
                app.playback.position_ms,
                app.playback.duration_ms,
                colors,
            );
        }
    }
}

/// Build karaoke-swept spans for the active lyric line:
/// - sung prefix in bold `active_color`
/// - current sweeping character in bold `colors.peak` (leading-edge glow)
/// - unsung suffix in bold dimmed `colors.text_muted` (or soft blend)
fn karaoke_active_spans(
    prefix: &str,
    text: &str,
    max_width: usize,
    lit_chars: usize,
    active_color: Color,
    colors: &ThemeColors,
) -> Vec<Span<'static>> {
    let prefix_w = Line::from(prefix).width();
    let budget = max_width.saturating_sub(prefix_w);
    let truncated = truncate_to_width(text, budget);
    let chars: Vec<char> = truncated.chars().collect();
    let total = chars.len();
    let lit = lit_chars.min(total);

    let sung_style = Style::default()
        .fg(active_color)
        .add_modifier(Modifier::BOLD);
    let lead_style = Style::default()
        .fg(colors.peak)
        .add_modifier(Modifier::BOLD);
    let unsung_fg = if colors.native_ansi {
        colors.text_muted
    } else {
        lerp_color(colors.text_muted, active_color, 0.22)
    };
    let unsung_style = Style::default()
        .fg(unsung_fg)
        .add_modifier(Modifier::BOLD);

    let mut spans = Vec::with_capacity(4);
    if !prefix.is_empty() {
        spans.push(Span::styled(prefix.to_string(), sung_style));
    }
    if total == 0 {
        return spans;
    }

    if lit == 0 {
        spans.push(Span::styled(truncated, unsung_style));
    } else if lit >= total {
        spans.push(Span::styled(truncated, sung_style));
    } else {
        if lit > 1 {
            let sung: String = chars[..lit - 1].iter().collect();
            spans.push(Span::styled(sung, sung_style));
        }
        let lead: String = chars[lit - 1..lit].iter().collect();
        spans.push(Span::styled(lead, lead_style));
        let rest: String = chars[lit..].iter().collect();
        if !rest.is_empty() {
            spans.push(Span::styled(rest, unsung_style));
        }
    }
    spans
}

fn render_centered_lyrics(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    dominant_accent: Option<Color>,
    colors: &ThemeColors,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let Some(doc) = app.lyrics.as_ref().filter(|d| !d.lines.is_empty()) else {
        let (badge, status_text) = app.playback_status_badge();
        let title = app
            .playback
            .current_track
            .as_ref()
            .map(|t| format!("{} — {}", t.title, t.artist.name))
            .unwrap_or_else(|| "当前无播放曲目".into());
        let fallback = vec![
            Line::from(Span::styled(
                title,
                Style::default()
                    .fg(colors.text)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                format!("{badge} {status_text}"),
                Style::default().fg(colors.text_secondary),
            )),
            Line::from(Span::styled(
                "暂无歌词",
                Style::default().fg(colors.text_muted),
            )),
        ];
        let pad = area.height.saturating_sub(fallback.len() as u16) / 2;
        let rect = Rect::new(
            area.x,
            area.y + pad,
            area.width,
            area.height.saturating_sub(pad),
        );
        frame.render_widget(
            Paragraph::new(fallback)
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true }),
            rect,
        );
        return;
    };

    let active_idx = active_lyric_index(&doc.lines, app.playback.position_ms, doc.offset_ms);
    let cursor_idx = app
        .lyrics_cursor
        .filter(|&i| i < doc.lines.len());
    let focus_idx = cursor_idx.or(active_idx);
    let active_color = dominant_accent.unwrap_or(colors.accent);
    let far_dim = if colors.native_ansi {
        Color::DarkGray
    } else {
        lerp_color(colors.surface, colors.text_muted, 0.45)
    };
    let trans_far_dim = if colors.native_ansi {
        Color::DarkGray
    } else {
        lerp_color(colors.surface, colors.text_muted, 0.55)
    };

    let mut rows: Vec<Line<'_>> = Vec::with_capacity(doc.lines.len() * 2);
    let mut target_row = 0usize;

    for (idx, line) in doc.lines.iter().enumerate() {
        let dist = focus_idx
            .map(|a| a.abs_diff(idx))
            .unwrap_or(idx.saturating_add(1));
        let is_active = active_idx == Some(idx);
        let is_cursor = cursor_idx == Some(idx);
        if focus_idx == Some(idx) {
            target_row = rows.len();
        }
        let main_style = match dist {
            0 => Style::default()
                .fg(active_color)
                .add_modifier(Modifier::BOLD),
            1 => Style::default().fg(colors.text_secondary),
            2 | 3 => Style::default().fg(colors.text_muted),
            _ => Style::default().fg(far_dim),
        };
        if is_cursor {
            let ts = format_ms(line.time_ms);
            let prefix = if is_active { "♪ " } else { "› " };
            let text_budget = (area.width as usize).saturating_sub(20).max(8);
            let body = truncate_to_width(&line.text, text_budget);
            rows.push(
                Line::from(vec![
                    Span::styled(
                        format!(" {prefix}[{ts}] "),
                        Style::default()
                            .fg(active_color)
                            .bg(colors.active_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        body,
                        Style::default()
                            .fg(colors.active_fg)
                            .bg(colors.active_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        "  [回车跳转] ",
                        Style::default()
                            .fg(colors.text_secondary)
                            .bg(colors.active_bg),
                    ),
                ]),
            );
        } else if is_active {
            let lit = karaoke_lit_char_count(
                &doc.lines,
                idx,
                app.playback.position_ms,
                doc.offset_ms,
                app.playback.duration_ms,
            );
            rows.push(Line::from(karaoke_active_spans(
                "♪ ",
                &line.text,
                area.width as usize,
                lit,
                active_color,
                colors,
            )));
        } else {
            rows.push(Line::from(Span::styled(
                truncate_to_width(&line.text, area.width as usize),
                main_style,
            )));
        }

        if app.config.show_lyric_translation {
            if let Some(trans) = line
                .translation
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let trans_style = match dist {
                    0 => Style::default().fg(colors.accent_alt),
                    1 => Style::default().fg(colors.text_muted),
                    _ => Style::default().fg(trans_far_dim),
                };
                rows.push(Line::from(Span::styled(
                    truncate_to_width(trans, area.width as usize),
                    trans_style,
                )));
            }
        }
    }

    let view_h = area.height as usize;
    let center_y = view_h / 2;
    let (start_idx, top_pad) = if target_row >= center_y {
        (target_row - center_y, 0usize)
    } else {
        (0usize, center_y - target_row)
    };
    let take_count = view_h.saturating_sub(top_pad);
    let visible: Vec<Line<'_>> = rows
        .into_iter()
        .skip(start_idx)
        .take(take_count)
        .collect();
    let render_rect = Rect::new(
        area.x,
        area.y + top_pad as u16,
        area.width,
        area.height.saturating_sub(top_pad as u16),
    );
    frame.render_widget(
        Paragraph::new(visible).alignment(Alignment::Center),
        render_rect,
    );
}

fn render_top_bar(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    let area = regions.top_bar;
    if area.width == 0 || area.height == 0 {
        return;
    }

    let block = Block::default()
        .borders(Borders::BOTTOM)
        .border_style(Style::default().fg(colors.border))
        .style(if colors.native_ansi {
            Style::default()
        } else {
            Style::default().bg(colors.bg)
        });
    frame.render_widget(block, area);

    let nav_y = area.y;
    let brand_w: u16 = 16;
    let brand_prefix = if app.kitty_graphics {
        "    "
    } else {
        " ◫  "
    };
    let brand_spans = vec![
        Span::styled(brand_prefix, Style::default().fg(colors.accent)),
        Span::styled(
            "BILI MUSIC",
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    frame.render_widget(
        Paragraph::new(Line::from(brand_spans)),
        Rect::new(area.x, nav_y, brand_w.min(area.width), 1),
    );

    for &(tab_rect, v) in &regions.sidebar_items {
        let active = app.view == v;
        let icon_str = if app.kitty_graphics {
            "  "
        } else {
            nav_fallback_icon(v)
        };
        let label = if active {
            format!(" {icon_str} {} ", v.label())
        } else {
            format!(" {icon_str} ")
        };
        let style = if active {
            Style::default()
                .fg(colors.active_fg)
                .bg(colors.active_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(colors.text_secondary)
        };
        frame.render_widget(Paragraph::new(Span::styled(label, style)), tab_rect);
    }

    if let Some(acc_rect) = regions.account_pill {
        let active = app.view == View::Account;
        let line = if app.auth_status.logged_in {
            let name = app
                .auth_status
                .username
                .as_deref()
                .unwrap_or("已登录");
            let text = if area.width >= 102 {
                format!(" {} · 在线 ", truncate_to_width(name, 12))
            } else {
                " 已登录 ".to_string()
            };
            Line::from(vec![
                Span::styled(" ●", Style::default().fg(colors.success)),
                Span::styled(
                    text,
                    if active {
                        Style::default()
                            .fg(colors.active_fg)
                            .bg(colors.active_bg)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(colors.text_secondary)
                    },
                ),
            ])
        } else {
            let text = if area.width >= 96 {
                " ○ 游客 · 登录 "
            } else {
                " ○ 登录 "
            };
            Line::from(Span::styled(
                text,
                if active {
                    Style::default()
                        .fg(colors.active_fg)
                        .bg(colors.active_bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(colors.text_muted)
                },
            ))
        };
        frame.render_widget(Paragraph::new(line), acc_rect);
    }
}

fn render_main_panel(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &mut App,
    colors: &ThemeColors,
) {
    if app.view == View::Discover {
        render_home_dashboard(frame, regions, app, colors);
        return;
    }

    // Wrap non-Home pages inside a sleek rounded panel matching the HTML prototype.
    let title = match app.view {
        View::Search => " ⌕ 搜索音乐 ",
        View::Library => " ▤ 我的音乐库 ",
        View::Queue => " ≡ 播放队列 ",
        View::Lyrics => " ♫ 歌词显示 ",
        View::Settings => " ⚙ 设置 ",
        View::Account => " ● 个人中心 ",
        View::Pages => " ▤ 视频分集 ",
        View::Discover => " 首页 ",
    };
    let mut panel_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border))
        .title(Span::styled(
            title,
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .style(if colors.native_ansi {
            Style::default()
        } else {
            Style::default().bg(colors.surface)
        });
    if app.view == View::Lyrics {
        let trans_label = if app.config.show_lyric_translation {
            "翻译:开"
        } else {
            "翻译:关"
        };
        let right_status = match &app.lyrics {
            Some(doc) if !doc.lines.is_empty() => format!(
                " {} · 偏移 {} · {} ",
                doc.source,
                format_offset_ms(doc.offset_ms),
                trans_label
            ),
            _ => format!(" {} ", trans_label),
        };
        panel_block = panel_block.title_top(
            Line::from(Span::styled(
                right_status,
                Style::default().fg(colors.text_muted),
            ))
            .right_aligned(),
        );
    }
    frame.render_widget(panel_block, regions.main_panel);

    match app.view {
        View::Discover => {}
        View::Search => render_search_view(frame, regions, app, colors),
        View::Library => render_library_view(frame, regions, app, colors),
        View::Queue => render_queue_view(frame, regions, app, colors),
        View::Lyrics => render_lyrics_panel(frame, regions, app, colors),
        View::Pages => render_multip_view(frame, regions, app, colors),
        View::Account => render_account_view(frame, regions, app, colors),
        View::Settings => render_settings_view(frame, regions, app, colors),
    }
}

fn render_lyrics_panel(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &mut App,
    colors: &ThemeColors,
) {
    let inner = regions.main_list;
    if inner.width < 12 || inner.height < 4 {
        return;
    }
    let dominant = if colors.native_ansi {
        None
    } else {
        app.cover_path
            .clone()
            .and_then(|p| app.cover_art.get_or_load(Path::new(&p)).and_then(|c| c.dominant_color))
    };
    render_centered_lyrics(frame, inner, app, dominant, colors);
}

fn quality_badge_label(q: bilimusic_core::models::AudioQuality) -> &'static str {
    match q {
        bilimusic_core::models::AudioQuality::HiRes => "无损音质",
        bilimusic_core::models::AudioQuality::Dolby => "杜比全景声",
        bilimusic_core::models::AudioQuality::K192 => "高品 192K",
        bilimusic_core::models::AudioQuality::K132 => "标准 132K",
        bilimusic_core::models::AudioQuality::K64 => "流畅 64K",
    }
}

fn render_home_dashboard(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &mut App,
    colors: &ThemeColors,
) {
    let surface_style = if colors.native_ansi {
        Style::default()
    } else {
        Style::default().bg(colors.surface)
    };

    // 1. Left Panel: ▶ 正在播放 (rounded mini-cover + metadata) + numbered playlist
    if let Some(left_box) = regions.home_left {
        let left_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(colors.border))
            .title(Span::styled(
                " ▶ 正在播放 ",
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ))
            .title_top(
                Line::from(Span::styled(
                    " 本地会话 ",
                    Style::default().fg(colors.text_muted),
                ))
                .right_aligned(),
            )
            .style(surface_style);
        let inner = left_block.inner(left_box);
        frame.render_widget(left_block, left_box);

        let padded = if inner.width > 2 {
            Rect::new(inner.x + 1, inner.y, inner.width - 2, inner.height)
        } else {
            inner
        };

        if let Some(cover_rect) = regions.home_cover {
            let kitty_draws_cover = app.kitty_graphics && app.cover_path.is_some();
            if !kitty_draws_cover {
                let cached = app
                    .cover_path
                    .clone()
                    .and_then(|p| app.cover_art.get_or_load(Path::new(&p)).cloned());
                if let Some(c) = cached {
                    render_cover_halfblock(c.image.as_ref(), cover_rect, frame.buffer_mut());
                } else {
                    render_cover_placeholder(cover_rect, frame.buffer_mut(), colors);
                }
            }

            let info_x = cover_rect.x + cover_rect.width + 2;
            let info_w = (padded.x + padded.width).saturating_sub(info_x);
            if info_w >= 8 {
                let iw = info_w as usize;
                let rows = cover_rect.height;
                let (title, artist, is_liked, part_info, dur_secs) =
                    match &app.playback.current_track {
                        Some(t) => {
                            let part = if t.page_count > 1 {
                                Some(
                                    t.part_title
                                        .as_deref()
                                        .filter(|s| !s.trim().is_empty())
                                        .map(|p| format!("分集：{p}（共{}P）", t.page_count))
                                        .unwrap_or_else(|| format!("多 P 视频 · 共 {} 分集", t.page_count)),
                                )
                            } else {
                                None
                            };
                            (
                                t.title.as_str(),
                                t.artist.name.as_str(),
                                app.liked_keys.contains(&t.id),
                                part,
                                t.duration_secs,
                            )
                        }
                        None => ("暂无播放曲目", "从下方选歌或按 / 搜索", false, None, 0),
                    };

                // Row 0: Single-line title with smooth marquee scrolling when overflowing
                let scroll_tick = if app.playback.status == PlaybackStatus::Playing {
                    app.deck_step / 3
                } else {
                    0
                };
                let title_display = marquee_to_width(title, iw, scroll_tick as usize);
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        title_display,
                        Style::default()
                            .fg(colors.text)
                            .add_modifier(Modifier::BOLD),
                    ))),
                    Rect::new(info_x, cover_rect.y, info_w, 1),
                );
                let mut next_row = 1u16;

                // Row 1: UP 主
                if next_row + 1 < rows || (rows == 2 && next_row == 1) {
                    let val_w = iw.saturating_sub(6);
                    let line = if val_w >= 4 {
                        Line::from(vec![
                            Span::styled("UP主  ", Style::default().fg(colors.text_muted)),
                            Span::styled(
                                truncate_to_width(artist, val_w),
                                Style::default().fg(colors.accent_alt),
                            ),
                        ])
                    } else {
                        Line::from(Span::styled(
                            truncate_to_width(artist, iw),
                            Style::default().fg(colors.accent_alt),
                        ))
                    };
                    frame.render_widget(
                        Paragraph::new(line),
                        Rect::new(info_x, cover_rect.y + next_row, info_w, 1),
                    );
                    next_row += 1;
                }

                // Row 2: 音质 + 时长
                if next_row + 1 < rows {
                    let dur_str = if app.playback.duration_ms > 0 {
                        format_ms(app.playback.duration_ms)
                    } else {
                        format_secs(dur_secs)
                    };
                    let q_val = format!(
                        "{} · {}",
                        quality_badge_label(app.config.preferred_quality),
                        dur_str
                    );
                    let val_w = iw.saturating_sub(6);
                    let line = if val_w >= 6 {
                        Line::from(vec![
                            Span::styled("音质  ", Style::default().fg(colors.text_muted)),
                            Span::styled(
                                truncate_to_width(&q_val, val_w),
                                Style::default().fg(colors.text_secondary),
                            ),
                        ])
                    } else {
                        Line::from(Span::styled(
                            truncate_to_width(&q_val, iw),
                            Style::default().fg(colors.text_secondary),
                        ))
                    };
                    frame.render_widget(
                        Paragraph::new(line),
                        Rect::new(info_x, cover_rect.y + next_row, info_w, 1),
                    );
                    next_row += 1;
                }

                // Row 3: 状态 + 播放模式 (or 分集 info for multi-P)
                if next_row + 1 < rows {
                    let (lbl, val, val_col) = if let Some(part_str) = part_info {
                        ("分集  ", part_str, colors.text_secondary)
                    } else {
                        let (st_icon, st_label) = app.playback_status_badge();
                        let mode_label = crate::app::play_mode_label(app.playback.play_mode);
                        ("状态  ", format!("{st_icon} {st_label} · {mode_label}"), colors.accent)
                    };
                    let val_w = iw.saturating_sub(6);
                    let line = if val_w >= 6 {
                        Line::from(vec![
                            Span::styled(lbl, Style::default().fg(colors.text_muted)),
                            Span::styled(
                                truncate_to_width(&val, val_w),
                                Style::default().fg(val_col),
                            ),
                        ])
                    } else {
                        Line::from(Span::styled(
                            truncate_to_width(&val, iw),
                            Style::default().fg(val_col),
                        ))
                    };
                    frame.render_widget(
                        Paragraph::new(line),
                        Rect::new(info_x, cover_rect.y + next_row, info_w, 1),
                    );
                }

                // Bottom row of cover block: Like button + queue position
                if rows >= 4 {
                    let like_span = if is_liked {
                        Span::styled(
                            "♥ 已收藏",
                            Style::default()
                                .fg(colors.error)
                                .add_modifier(Modifier::BOLD),
                        )
                    } else {
                        Span::styled("♡ 收藏", Style::default().fg(colors.text_secondary))
                    };
                    let mut spans = vec![like_span];
                    if let Some(cur_idx) = app.current_index {
                        if !app.queue.is_empty() && info_w >= 17 {
                            spans.push(Span::styled("  ·  ", Style::default().fg(colors.border)));
                            spans.push(Span::styled(
                                format!("队列 {}/{}", cur_idx + 1, app.queue.len()),
                                Style::default().fg(colors.text_muted),
                            ));
                        }
                    }
                    frame.render_widget(
                        Paragraph::new(Line::from(spans)),
                        Rect::new(info_x, cover_rect.y + rows - 1, info_w, 1),
                    );
                }
            }

            // Equal 1-row gap below the cover before the divider line (matching the 1-row top gap!)
            if let Some(sub_hdr) = regions.sub_header {
                let extra_y = cover_rect.y + cover_rect.height + 1;
                let extra_avail = sub_hdr.y.saturating_sub(extra_y);
                let pw = padded.width as usize;
                if extra_avail >= 2 && pw >= 16 {
                    frame.render_widget(
                        Paragraph::new(Span::styled(
                            "─".repeat(pw),
                            Style::default().fg(colors.border),
                        )),
                        Rect::new(padded.x, extra_y, padded.width, 1),
                    );
                    let next_text = next_queue_track_title(app)
                        .map(|t| format!("下一首：{t}"))
                        .unwrap_or_else(|| "下一首：队列末尾（按 R 开启无限漫游）".into());
                    frame.render_widget(
                        Paragraph::new(Line::from(Span::styled(
                            truncate_to_width(&next_text, pw),
                            Style::default().fg(colors.text_muted),
                        ))),
                        Rect::new(padded.x, extra_y + 1, padded.width, 1),
                    );
                }
            }
        }

        // Section tabs: 接下来播放 / 热歌榜 / 音乐区
        if let Some(hdr) = regions.sub_header {
            let mut spans = Vec::new();
            for (idx, &tab) in DiscoverTab::ALL.iter().enumerate() {
                if idx > 0 {
                    spans.push(Span::raw(" "));
                }
                let active = app.discover_tab == tab;
                let count_suffix = if tab == DiscoverTab::UpNext && !app.queue.is_empty() {
                    format!("({})", app.queue.len())
                } else {
                    String::new()
                };
                let style = if active {
                    Style::default()
                        .fg(colors.accent)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(colors.text_muted)
                };
                spans.push(Span::styled(
                    format!(" {}{} ", tab.label(), count_suffix),
                    style,
                ));
            }
            frame.render_widget(Paragraph::new(Line::from(spans)), hdr);
        }

        // Compact track list in left panel
        let (loading, tracks, selected, empty_msg): (bool, &[Track], usize, &str) =
            match app.discover_tab {
                DiscoverTab::UpNext => {
                    if app.home_showing_queue() {
                        (false, &app.queue, app.queue_selected, "队列为空")
                    } else {
                        (
                            app.toplist_loading,
                            &app.toplist_tracks,
                            app.toplist_selected,
                            "暂无曲目，按 / 搜索或 r 刷新",
                        )
                    }
                }
                DiscoverTab::Toplist => (
                    app.toplist_loading,
                    &app.toplist_tracks,
                    app.toplist_selected,
                    "暂无热歌榜，按 r 刷新",
                ),
                DiscoverTab::RegionRcmd => (
                    app.region_loading,
                    &app.region_tracks,
                    app.region_selected,
                    "暂无推荐，按 r 刷新",
                ),
            };
        if regions.main_list.height > 0 {
            if loading {
                frame.render_widget(
                    Paragraph::new(" 正在加载曲目...")
                        .style(Style::default().fg(colors.accent_alt)),
                    regions.main_list,
                );
            } else if tracks.is_empty() {
                frame.render_widget(
                    Paragraph::new(format!(" {empty_msg}"))
                        .style(Style::default().fg(colors.text_muted)),
                    regions.main_list,
                );
            } else {
                let stride = regions.list_item_height.max(1) as usize;
                let vis_items = (regions.main_list.height as usize / stride).max(1);
                let start = regions.list_scroll_offset.min(tracks.len());
                let end = (start + vis_items).min(tracks.len());
                let row_w = regions.main_list.width as usize;
                let items: Vec<ListItem<'_>> = tracks[start..end]
                    .iter()
                    .enumerate()
                    .map(|(offset, t)| {
                        let idx = start + offset;
                        let is_sel = idx == selected;
                        let is_playing = app
                            .playback
                            .current_track
                            .as_ref()
                            .is_some_and(|cur| cur.id == t.id);
                        let dur = format_secs(t.duration_secs);
                        let subtitle = if app.liked_keys.contains(&t.id) {
                            format!("{}  ·  ♥ 已收藏", t.artist.name)
                        } else {
                            t.artist.name.clone()
                        };
                        build_card_list_item(
                            CardItemSpec {
                                index: idx,
                                is_selected: is_sel,
                                is_playing,
                                title: &t.title,
                                liked: app.liked_keys.contains(&t.id),
                                subtitle: &subtitle,
                                right_label: &dur,
                                width: row_w,
                                stride,
                                dimmed_tags: true,
                            },
                            colors,
                        )
                    })
                    .collect();
                frame.render_widget(List::new(items), regions.main_list);
            }
        }
    }

    // 2. Center Panel: 当前像素唱机（小电视 / 糖豆人 / 吃豆人 / 黑胶 / 磁带 / CD）+ 进度条 + 控制栏
    if let Some(center_box) = regions.home_center {
        let playing = app.playback.status == PlaybackStatus::Playing;
        let status_title = format!(
            " 16-BIT · {} ",
            if playing { "播放中" } else { "已暂停" }
        );
        let center_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(colors.border))
            .title(Span::styled(
                format!(" {} {} ", app.deck_style.icon(), app.deck_style.label()),
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ))
            .title_top(
                Line::from(Span::styled(
                    status_title,
                    Style::default().fg(colors.text_muted),
                ))
                .right_aligned(),
            )
            .style(surface_style);
        let inner = center_block.inner(center_box);
        frame.render_widget(center_block, center_box);

        let padded = if inner.width > 2 {
            Rect::new(inner.x + 1, inner.y, inner.width - 2, inner.height)
        } else {
            inner
        };

        // Center 16-bit Pixel Deck Stage (in Kitty drawn razor-sharp at 768x448 via KittyOverlayManager;
        // in non-Kitty terminals drawn cleanly with half-block sampling).
        if let Some(deck_slot) = regions.home_deck {
            if !app.kitty_graphics {
                let fit = fit_centered_rect(deck_slot, DECK_ASPECT_RATIO);
                render_pixel_deck_halfblock(
                    app.deck_style,
                    app.active_palette(),
                    app.deck_step,
                    playing,
                    fit,
                    frame.buffer_mut(),
                );
            }
        }

        // Progress bar + centered controls
        if padded.height >= 6 && padded.width >= 16 {
            let prog_y = padded.y + padded.height - 3;
            let prog = Rect::new(padded.x, prog_y, padded.width, 1);
            let pos = app.playback.position_ms;
            let dur = app.playback.duration_ms;
            let elapsed = format_ms(pos);
            let remain = if dur > 0 {
                format!("-{}", format_ms(dur.saturating_sub(pos)))
            } else {
                "-00:00".to_string()
            };
            if let Some(sb) = regions.seek_bar {
                if sb.x > prog.x {
                    frame.render_widget(
                        Paragraph::new(Span::styled(
                            elapsed,
                            Style::default().fg(colors.text_secondary),
                        )),
                        Rect::new(prog.x, prog.y, 5.min(prog.width), 1),
                    );
                }
                render_seek_bar(frame.buffer_mut(), sb, pos, dur, colors);
                let rem_x = sb.x + sb.width + 1;
                if rem_x < prog.x + prog.width {
                    frame.render_widget(
                        Paragraph::new(Span::styled(
                            remain,
                            Style::default().fg(colors.text_muted),
                        )),
                        Rect::new(rem_x, prog.y, (prog.x + prog.width).saturating_sub(rem_x), 1),
                    );
                }
            }

            let cy = padded.y + padded.height - 1;
            let mode_icon = play_mode_icon(app.playback.play_mode);
            let play_icon = match app.playback.status {
                PlaybackStatus::Playing => " ❚❚ ",
                _ => "  ▶ ",
            };
            let show_vol = padded.width >= 50;
            let show_queue = padded.width >= 26;
            let mut spans = vec![
                Span::styled(
                    format!(" {mode_icon} "),
                    Style::default()
                        .fg(colors.accent)
                        .bg(colors.active_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" │ ", Style::default().fg(colors.border)),
                Span::styled(" ◀◀ ", Style::default().fg(colors.text_secondary)),
                Span::raw(" "),
                Span::styled(
                    play_icon,
                    Style::default()
                        .fg(colors.active_fg)
                        .bg(colors.active_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" "),
                Span::styled(" ▶▶ ", Style::default().fg(colors.text_secondary)),
            ];
            if show_vol {
                spans.push(Span::styled(" │ ", Style::default().fg(colors.border)));
                let vol_icon_str = if app.kitty_graphics {
                    "   "
                } else if app.is_muted() {
                    "✕  "
                } else {
                    "◁  "
                };
                if app.is_muted() {
                    spans.push(Span::styled(vol_icon_str, Style::default().fg(colors.warning)));
                    spans.push(Span::styled("▮".repeat(10), Style::default().fg(colors.border)));
                    spans.push(Span::styled("   0%", Style::default().fg(colors.text_muted)));
                } else {
                    let pct = (app.playback.volume * 100.0).round() as u32;
                    let filled = ((app.playback.volume * 10.0).round() as usize).min(10);
                    let empty = 10 - filled;
                    spans.push(Span::styled(vol_icon_str, Style::default().fg(colors.accent)));
                    spans.push(Span::styled("▮".repeat(filled), Style::default().fg(colors.accent)));
                    spans.push(Span::styled("▮".repeat(empty), Style::default().fg(colors.border)));
                    spans.push(Span::styled(
                        format!(" {:>3}%", pct),
                        Style::default().fg(colors.text_secondary),
                    ));
                }
            }
            if show_queue {
                spans.push(Span::styled(" │ ", Style::default().fg(colors.border)));
                let q_style = if app.queue_modal_open {
                    Style::default()
                        .fg(colors.active_fg)
                        .bg(colors.active_bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(colors.text_secondary)
                };
                let q_label = if app.kitty_graphics { "    " } else { " ≡  " };
                spans.push(Span::styled(q_label, q_style));
            }
            frame.render_widget(
                Paragraph::new(Line::from(spans)).alignment(Alignment::Center),
                Rect::new(padded.x, cy, padded.width, 1),
            );
        }
    }

    // 3. Right Panel: ☷ 歌词 + 01:42 / 03:57
    if let Some(right_box) = regions.home_right {
        let time_str = format!(
            " {} / {} ",
            format_ms(app.playback.position_ms),
            format_ms(app.playback.duration_ms)
        );
        let right_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(colors.border))
            .title(Span::styled(
                " ≡ 歌词 ",
                Style::default()
                    .fg(colors.accent)
                    .add_modifier(Modifier::BOLD),
            ))
            .title_top(
                Line::from(Span::styled(
                    time_str,
                    Style::default().fg(colors.text_muted),
                ))
                .right_aligned(),
            )
            .style(surface_style);
        let inner = right_block.inner(right_box);
        frame.render_widget(right_block, right_box);

        let padded = if inner.width > 2 && inner.height > 2 {
            Rect::new(inner.x + 1, inner.y + 1, inner.width - 2, inner.height - 2)
        } else {
            inner
        };
        render_home_lyrics(frame, padded, app, colors);
    }
}

fn render_home_lyrics(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    colors: &ThemeColors,
) {
    if area.width < 6 || area.height == 0 {
        return;
    }
    let Some(doc) = &app.lyrics else {
        let msg = if app.playback.current_track.is_some() {
            "暂无歌词\n\n按 l 或点击标题查看全屏歌词"
        } else {
            "等待播放歌曲..."
        };
        frame.render_widget(
            Paragraph::new(msg)
                .alignment(Alignment::Center)
                .style(Style::default().fg(colors.text_muted)),
            area,
        );
        return;
    };
    if doc.lines.is_empty() {
        frame.render_widget(
            Paragraph::new("纯音乐，请欣赏")
                .alignment(Alignment::Center)
                .style(Style::default().fg(colors.text_muted)),
            area,
        );
        return;
    }

    let active_idx = active_lyric_index(&doc.lines, app.playback.position_ms, doc.offset_ms);
    let center_idx = active_idx.unwrap_or(0);
    let vis_rows = area.height as usize;
    let half = vis_rows / 2;
    let start = center_idx.saturating_sub(half);
    let max_w = area.width as usize;

    let far_dim = if colors.native_ansi {
        Color::DarkGray
    } else {
        lerp_color(colors.bg, colors.text_muted, 0.45)
    };

    let mut rendered: Vec<Line<'_>> = Vec::with_capacity(vis_rows);
    for (idx, line) in doc.lines.iter().enumerate().skip(start) {
        if rendered.len() >= vis_rows {
            break;
        }
        let is_active = active_idx == Some(idx);
        let dist = idx.abs_diff(center_idx);
        if is_active {
            let lit = karaoke_lit_char_count(
                &doc.lines,
                idx,
                app.playback.position_ms,
                doc.offset_ms,
                app.playback.duration_ms,
            );
            rendered.push(Line::from(karaoke_active_spans(
                "♪ ",
                &line.text,
                max_w,
                lit,
                colors.accent,
                colors,
            )));
        } else {
            let fg = if dist <= 1 {
                colors.text_secondary
            } else if dist <= 3 {
                colors.text_muted
            } else {
                far_dim
            };
            rendered.push(Line::from(Span::styled(
                format!("  {}", truncate_to_width(&line.text, max_w.saturating_sub(2))),
                Style::default().fg(fg),
            )));
        }

        if app.config.show_lyric_translation && rendered.len() < vis_rows && dist <= 1 {
            if let Some(tr) = &line.translation {
                if !tr.trim().is_empty() {
                    rendered.push(Line::from(Span::styled(
                        format!("  {}", truncate_to_width(tr, max_w.saturating_sub(2))),
                        Style::default().fg(if is_active {
                            colors.text_secondary
                        } else {
                            colors.text_muted
                        }),
                    )));
                }
            }
        }
    }

    frame.render_widget(Paragraph::new(rendered), area);
}

fn render_library_view(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    if let Some(header_area) = regions.sub_header {
        let mut spans = Vec::new();
        for (idx, &tab) in LibraryTab::ALL.iter().enumerate() {
            if idx > 0 {
                spans.push(Span::raw(" "));
            }
            let active = app.library_tab == tab;
            let style = if active {
                Style::default()
                    .fg(colors.active_fg)
                    .bg(colors.active_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(colors.text_muted)
            };
            spans.push(Span::styled(format!(" {} ", tab.label()), style));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), header_area);
    }

    let mut inner_regions = regions.clone();
    inner_regions.sub_header = None;
    match app.library_tab {
        LibraryTab::Liked => render_liked_view(frame, &inner_regions, app, colors),
        LibraryTab::Playlists => render_playlists_view(frame, &inner_regions, app, colors),
        LibraryTab::Favorites => render_favorites_view(frame, &inner_regions, app, colors),
        LibraryTab::History => render_history_view(frame, &inner_regions, app, colors),
        LibraryTab::Collections => render_saved_collections_view(frame, &inner_regions, app, colors),
    }
}

fn render_liked_view(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    if app.liked_loading {
        frame.render_widget(
            Paragraph::new(" 正在加载「我喜欢的」...")
                .style(Style::default().fg(colors.accent_alt)),
            regions.main_list,
        );
        return;
    }
    if app.liked_tracks.is_empty() {
        frame.render_widget(
            Paragraph::new(" 还没有喜欢的歌曲，选中任意歌曲按 f 即可收藏。")
                .style(Style::default().fg(colors.text_muted)),
            regions.main_list,
        );
        return;
    }
    render_track_table(
        frame,
        regions.table_header,
        regions.main_list,
        regions.list_scroll_offset,
        &app.liked_tracks,
        Some(app.liked_selected),
        None,
        app,
        colors,
    );
    if let Some(footer_area) = regions.list_footer {
        render_list_footer(
            frame,
            footer_area,
            &format!("共 {} 首 · 我喜欢的", app.liked_tracks.len()),
            colors,
        );
    }
}

fn render_favorites_view(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    if !app.auth_status.logged_in {
        let lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                " 请先按 u 登录哔哩哔哩以浏览收藏夹",
                Style::default()
                    .fg(colors.warning)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(
                " 也可以按 5 前往账号页，按 S 使用短信验证码登录。",
                Style::default().fg(colors.text_secondary),
            )),
        ];
        frame.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: true }),
            regions.main_list,
        );
        return;
    }

    if let Some(folder) = &app.fav_active_folder {
        if app.fav_loading {
            frame.render_widget(
                Paragraph::new(" 正在加载收藏夹曲目...")
                    .style(Style::default().fg(colors.accent_alt)),
                regions.main_list,
            );
            return;
        }
        if app.fav_items.is_empty() {
            frame.render_widget(
                Paragraph::new(" 当前收藏夹暂无歌曲，按 Esc 返回收藏夹列表。")
                    .style(Style::default().fg(colors.text_muted)),
                regions.main_list,
            );
            return;
        }
        if let Some(hdr) = regions.table_header {
            let left = format!(
                " ◀ B站收藏夹 / {}  ·  共 {} 首歌曲",
                folder.title,
                app.fav_items.len()
            );
            let right = "[Esc] 返回收藏夹 ";
            let w = hdr.width as usize;
            let right_w = Line::from(right).width();
            let left_trunc = truncate_to_width(&left, w.saturating_sub(right_w + 1));
            let gap = w.saturating_sub(Line::from(left_trunc.as_str()).width() + right_w);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        left_trunc,
                        Style::default()
                            .fg(colors.accent)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" ".repeat(gap)),
                    Span::styled(right, Style::default().fg(colors.text_muted)),
                ])),
                hdr,
            );
        }
        render_track_table(
            frame,
            None,
            regions.main_list,
            regions.list_scroll_offset,
            &app.fav_items,
            Some(app.fav_item_selected),
            None,
            app,
            colors,
        );
        if let Some(footer_area) = regions.list_footer {
            let more = if app.fav_has_more {
                "   [< / >] 翻页"
            } else {
                ""
            };
            render_list_footer(
                frame,
                footer_area,
                &format!(
                    "{} · 第 {} 页 · 共 {} 首{more}   [Esc] 返回",
                    folder.title,
                    app.fav_page,
                    app.fav_items.len()
                ),
                colors,
            );
        }
        return;
    }

    if app.fav_loading {
        frame.render_widget(
            Paragraph::new(" 正在加载哔哩哔哩收藏夹...")
                .style(Style::default().fg(colors.accent_alt)),
            regions.main_list,
        );
        return;
    }
    if app.fav_folders.is_empty() {
        frame.render_widget(
            Paragraph::new(" 暂无收藏夹，按 r 刷新。")
                .style(Style::default().fg(colors.text_muted)),
            regions.main_list,
        );
        return;
    }

    let stride = regions.list_item_height.max(1) as usize;
    let vis_items = (regions.main_list.height as usize / stride).max(1);
    let w = regions.main_list.width as usize;
    let items: Vec<ListItem<'_>> = app
        .fav_folders
        .iter()
        .skip(regions.list_scroll_offset)
        .take(vis_items)
        .enumerate()
        .map(|(visible_i, folder)| {
            let idx = regions.list_scroll_offset + visible_i;
            let is_sel = idx == app.fav_folder_selected;
            let (badge, kind) = if folder.is_season {
                ("合集", "哔哩哔哩合集  ·  按回车查看曲目")
            } else {
                ("收藏夹", "哔哩哔哩收藏夹  ·  按回车查看曲目 / 按 i 转存歌单")
            };
            let right = format!("{} 首 ›", folder.media_count);
            build_collection_card_item(
                CollectionCardSpec {
                    is_selected: is_sel,
                    badge,
                    title: &folder.title,
                    liked: false,
                    subtitle: kind,
                    right_label: &right,
                    width: w,
                    stride,
                },
                colors,
            )
        })
        .collect();
    frame.render_widget(List::new(items), regions.main_list);
    if let Some(footer_area) = regions.list_footer {
        render_list_footer(
            frame,
            footer_area,
            &format!("共 {} 个收藏夹   [回车] 打开  [i] 转存歌单", app.fav_folders.len()),
            colors,
        );
    }
}

fn render_playlists_view(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    if let Some(pl) = &app.playlist_active {
        if app.playlists_loading {
            frame.render_widget(
                Paragraph::new(" 正在加载歌单曲目...")
                    .style(Style::default().fg(colors.accent_alt)),
                regions.main_list,
            );
            return;
        }
        if app.playlist_tracks.is_empty() {
            frame.render_widget(
                Paragraph::new(" 歌单为空，在发现/搜索/收藏夹中选中歌曲按 b 可添加到歌单。")
                    .style(Style::default().fg(colors.text_muted)),
                regions.main_list,
            );
            return;
        }
        if let Some(hdr) = regions.table_header {
            let left = format!(" ◀ 本地歌单 / {}  ·  共 {} 首歌曲", pl.name, app.playlist_tracks.len());
            let right = "[Esc] 返回歌单 ";
            let w = hdr.width as usize;
            let right_w = Line::from(right).width();
            let left_trunc = truncate_to_width(&left, w.saturating_sub(right_w + 1));
            let gap = w.saturating_sub(Line::from(left_trunc.as_str()).width() + right_w);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        left_trunc,
                        Style::default()
                            .fg(colors.accent)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" ".repeat(gap)),
                    Span::styled(right, Style::default().fg(colors.text_muted)),
                ])),
                hdr,
            );
        }
        render_track_table(
            frame,
            None,
            regions.main_list,
            regions.list_scroll_offset,
            &app.playlist_tracks,
            Some(app.playlist_track_selected),
            None,
            app,
            colors,
        );
        if let Some(footer_area) = regions.list_footer {
            render_list_footer(
                frame,
                footer_area,
                &format!(
                    "{} · 共 {} 首   [回车]从此处播整单  [M]移到其他歌单  [d]移出  [Esc]返回歌单",
                    pl.name,
                    app.playlist_tracks.len()
                ),
                colors,
            );
        }
        return;
    }

    if app.playlists_loading {
        frame.render_widget(
            Paragraph::new(" 正在加载本地歌单...")
                .style(Style::default().fg(colors.accent_alt)),
            regions.main_list,
        );
        return;
    }
    let custom_playlists = app.custom_playlists();
    if custom_playlists.is_empty() {
        frame.render_widget(
            Paragraph::new(" 暂无本地歌单，在任意页面按 N 可随时新建歌单。")
                .style(Style::default().fg(colors.text_muted)),
            regions.main_list,
        );
        return;
    }

    let stride = regions.list_item_height.max(1) as usize;
    let vis_items = (regions.main_list.height as usize / stride).max(1);
    let w = regions.main_list.width as usize;
    let items: Vec<ListItem<'_>> = custom_playlists
        .iter()
        .skip(regions.list_scroll_offset)
        .take(vis_items)
        .enumerate()
        .map(|(visible_i, pl)| {
            let idx = regions.list_scroll_offset + visible_i;
            let is_sel = idx == app.playlist_selected;
            let kind = "本地自建歌单  ·  按回车打开 / 按 E 重命名 / 按 d 删除";
            let right = format!("{} 首 ›", pl.track_count);
            build_collection_card_item(
                CollectionCardSpec {
                    is_selected: is_sel,
                    badge: "歌单",
                    title: &pl.name,
                    liked: false,
                    subtitle: kind,
                    right_label: &right,
                    width: w,
                    stride,
                },
                colors,
            )
        })
        .collect();
    frame.render_widget(List::new(items), regions.main_list);
    if let Some(footer_area) = regions.list_footer {
        render_list_footer(
            frame,
            footer_area,
            &format!(
                "共 {} 个本地歌单   [回车]打开  [N]新建  [E]重命名  [d]删除",
                custom_playlists.len()
            ),
            colors,
        );
    }
}

fn render_saved_collections_view(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    if let Some(col) = &app.saved_collection_active {
        if let Some(header_area) = regions.table_header {
            let title_text = format!(
                " ◀ {} · {} · 共 {} 首",
                col.title,
                col.owner.name,
                col.tracks.len()
            );
            let right_hint = "[Esc] 返回收藏合集 ";
            let max_left =
                (header_area.width as usize).saturating_sub(Line::from(right_hint).width() + 2);
            let left_str = truncate_to_width(&title_text, max_left);
            let pad = (header_area.width as usize)
                .saturating_sub(Line::from(left_str.as_str()).width())
                .saturating_sub(Line::from(right_hint).width());
            let line = Line::from(vec![
                Span::styled(
                    left_str,
                    Style::default()
                        .fg(colors.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" ".repeat(pad)),
                Span::styled(right_hint, Style::default().fg(colors.text_muted)),
            ]);
            frame.render_widget(Paragraph::new(line), header_area);
        }

        if col.tracks.is_empty() {
            frame.render_widget(
                Paragraph::new(" 该合集暂无曲目，按 Esc 返回收藏合集。")
                    .style(Style::default().fg(colors.text_muted)),
                regions.main_list,
            );
        } else {
            render_track_table(
                frame,
                None,
                regions.main_list,
                regions.list_scroll_offset,
                &col.tracks,
                Some(app.saved_collection_track_selected),
                None,
                app,
                colors,
            );
        }
        if let Some(footer_area) = regions.list_footer {
            render_list_footer(
                frame,
                footer_area,
                &format!(
                    "{} · {} · 共 {} 首   [回车]从此处播整集  [A]从头播整集  [s]顺序/循环/随机  [Esc]返回",
                    col.title,
                    col.owner.name,
                    col.tracks.len()
                ),
                colors,
            );
        }
        return;
    }

    if app.saved_collections_loading {
        frame.render_widget(
            Paragraph::new(" 正在加载收藏合集...")
                .style(Style::default().fg(colors.accent_alt)),
            regions.main_list,
        );
        return;
    }
    if app.saved_collections.is_empty() {
        frame.render_widget(
            Paragraph::new(" 暂无收藏合集，在「搜索 → 歌单/合集」中按 f / F 可收藏喜欢的合集。")
                .style(Style::default().fg(colors.text_muted)),
            regions.main_list,
        );
        return;
    }

    let stride = regions.list_item_height.max(1) as usize;
    let vis_items = (regions.main_list.height as usize / stride).max(1);
    let w = regions.main_list.width as usize;
    let items: Vec<ListItem<'_>> = app
        .saved_collections
        .iter()
        .skip(regions.list_scroll_offset)
        .take(vis_items)
        .enumerate()
        .map(|(visible_i, col)| {
            let idx = regions.list_scroll_offset + visible_i;
            let is_sel = idx == app.saved_collection_selected;
            let preview = col
                .tracks
                .first()
                .map(|t| format!("含：{}", t.title))
                .unwrap_or_default();
            let subtitle = if preview.is_empty() {
                format!("UP 主：{}  ·  {}", col.owner.name, col.kind.label())
            } else {
                format!("UP 主：{}  ·  {}  ·  {preview}", col.owner.name, col.kind.label())
            };
            let right = format!("{} 首 ›", col.tracks.len());
            build_collection_card_item(
                CollectionCardSpec {
                    is_selected: is_sel,
                    badge: col.kind.label(),
                    title: &col.title,
                    liked: true,
                    subtitle: &subtitle,
                    right_label: &right,
                    width: w,
                    stride,
                },
                colors,
            )
        })
        .collect();
    frame.render_widget(List::new(items), regions.main_list);
    if let Some(footer_area) = regions.list_footer {
        render_list_footer(
            frame,
            footer_area,
            &format!(
                "收藏合集 · 共 {} 个   [回车]展开选歌  [A]整集播放  [d]取消收藏  [s]顺序/循环/随机",
                app.saved_collections.len()
            ),
            colors,
        );
    }
}

fn render_history_view(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    if app.history_loading {
        frame.render_widget(
            Paragraph::new(" 正在加载最近播放...")
                .style(Style::default().fg(colors.accent_alt)),
            regions.main_list,
        );
        return;
    }
    if app.history_tracks.is_empty() {
        frame.render_widget(
            Paragraph::new(" 暂无最近播放记录。")
                .style(Style::default().fg(colors.text_muted)),
            regions.main_list,
        );
        return;
    }
    render_track_table(
        frame,
        regions.table_header,
        regions.main_list,
        regions.list_scroll_offset,
        &app.history_tracks,
        Some(app.history_selected),
        None,
        app,
        colors,
    );
    if let Some(footer_area) = regions.list_footer {
        render_list_footer(
            frame,
            footer_area,
            &format!("共 {} 首 · 最近播放", app.history_tracks.len()),
            colors,
        );
    }
}

/// Split a track title into clean title spans and dimmed bracketed tag spans (`【...】`, `[...]`).
fn split_title_with_dimmed_tags(title: &str) -> Vec<(String, bool)> {
    let mut parts: Vec<(String, bool)> = Vec::new();
    let mut buf = String::new();
    let mut in_bracket: Option<char> = None;

    for ch in title.chars() {
        if let Some(close) = in_bracket {
            buf.push(ch);
            if ch == close {
                parts.push((std::mem::take(&mut buf), true));
                in_bracket = None;
            }
        } else if ch == '【' || ch == '[' {
            if !buf.is_empty() {
                parts.push((std::mem::take(&mut buf), false));
            }
            buf.push(ch);
            in_bracket = Some(if ch == '【' { '】' } else { ']' });
        } else {
            buf.push(ch);
        }
    }
    if !buf.is_empty() {
        parts.push((buf, false));
    }
    parts
}

fn build_aligned_title_spans(
    track: &Track,
    liked: bool,
    show_part: bool,
    max_w: usize,
    title_style: Style,
    tag_style: Style,
    heart_style: Style,
) -> Vec<Span<'static>> {
    if max_w == 0 {
        return Vec::new();
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;

    let push_segment = |spans: &mut Vec<Span<'static>>, used: &mut usize, text: &str, style: Style| {
        if *used >= max_w {
            return;
        }
        let rem = max_w - *used;
        let truncated = truncate_to_width(text, rem);
        let w = Line::from(truncated.as_str()).width();
        if w > 0 {
            *used += w;
            spans.push(Span::styled(truncated, style));
        }
    };

    for (seg, is_tag) in split_title_with_dimmed_tags(&track.title) {
        push_segment(
            &mut spans,
            &mut used,
            &seg,
            if is_tag { tag_style } else { title_style },
        );
    }
    if show_part {
        if let Some(part) = &track.part_title {
            push_segment(&mut spans, &mut used, &format!(" [{part}]"), tag_style);
        }
    } else if track.page_count > 1 {
        push_segment(
            &mut spans,
            &mut used,
            &format!(" [{}P]", track.page_count),
            tag_style,
        );
    }
    if liked && used + 2 <= max_w {
        push_segment(&mut spans, &mut used, " ♥", heart_style);
    }
    if used < max_w {
        spans.push(Span::styled(" ".repeat(max_w - used), title_style));
    }
    spans
}

struct CollectionCardSpec<'a> {
    is_selected: bool,
    badge: &'a str,
    title: &'a str,
    liked: bool,
    subtitle: &'a str,
    right_label: &'a str,
    width: usize,
    stride: usize,
}

/// Distinct container card for playlists / folders / collections so they stand out immediately
/// from individual song rows (`▤ [歌单] Title ... N 首 ›`).
fn build_collection_card_item(
    spec: CollectionCardSpec<'_>,
    colors: &ThemeColors,
) -> ListItem<'static> {
    let w = spec.width;
    let bg_style = if spec.is_selected {
        Style::default().bg(colors.active_bg)
    } else {
        Style::default()
    };

    let bar_span = if spec.is_selected {
        Span::styled(
            "▌ ",
            bg_style.fg(colors.accent).add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled("  ", bg_style)
    };

    let icon_span = Span::styled(
        "▤ ",
        bg_style
            .fg(if spec.is_selected {
                colors.accent
            } else {
                colors.accent_alt
            })
            .add_modifier(Modifier::BOLD),
    );
    let badge_text = format!("[{}] ", spec.badge);
    let badge_w = Line::from(badge_text.as_str()).width();
    let badge_span = Span::styled(
        badge_text,
        bg_style
            .fg(if spec.is_selected {
                colors.accent
            } else {
                colors.accent_alt
            })
            .add_modifier(Modifier::BOLD),
    );

    let right_text = format!(" {} ", spec.right_label);
    let right_w = Line::from(right_text.as_str()).width();
    let right_style = bg_style.fg(if spec.is_selected {
        colors.accent
    } else {
        colors.text_secondary
    });

    let title_style = if spec.is_selected {
        bg_style.fg(colors.active_fg).add_modifier(Modifier::BOLD)
    } else {
        bg_style.fg(colors.text).add_modifier(Modifier::BOLD)
    };
    let heart_style = bg_style.fg(colors.accent);

    let prefix_w = 2 + 2 + badge_w; // bar (2) + "▤ " (2) + badge
    let title_w = w.saturating_sub(prefix_w + right_w);
    let heart_w = if spec.liked { 2 } else { 0 };
    let clean = truncate_to_width(spec.title, title_w.saturating_sub(heart_w));
    let clean_w = Line::from(clean.as_str()).width();

    let mut row0_spans = vec![bar_span.clone(), icon_span, badge_span, Span::styled(clean, title_style)];
    let mut used = clean_w;
    if spec.liked && used + 2 <= title_w {
        row0_spans.push(Span::styled(" ♥", heart_style));
        used += 2;
    }
    if used < title_w {
        row0_spans.push(Span::styled(" ".repeat(title_w - used), bg_style));
    }
    row0_spans.push(Span::styled(right_text, right_style));

    if spec.stride <= 1 {
        return ListItem::new(Line::from(row0_spans)).style(bg_style);
    }

    let indent_w = 2usize; // align under badge
    let sub_budget = w.saturating_sub(2 + indent_w + 1);
    let sub_trunc = truncate_to_width(spec.subtitle, sub_budget);
    let sub_w = Line::from(sub_trunc.as_str()).width();
    let sub_pad = w.saturating_sub(2 + indent_w + sub_w);
    let sub_style = bg_style.fg(if spec.is_selected {
        colors.text_secondary
    } else {
        colors.text_muted
    });

    let row1 = Line::from(vec![
        bar_span,
        Span::styled(" ".repeat(indent_w), bg_style),
        Span::styled(sub_trunc, sub_style),
        Span::styled(" ".repeat(sub_pad), bg_style),
    ]);

    let mut lines = vec![Line::from(row0_spans), row1];
    if spec.stride >= 3 {
        let div_fg = if colors.native_ansi {
            colors.border
        } else {
            lerp_color(colors.surface, colors.border, 0.45)
        };
        lines.push(Line::from(Span::styled(
            "─".repeat(w),
            Style::default().fg(div_fg),
        )));
    }
    ListItem::new(lines)
}

struct CardItemSpec<'a> {
    index: usize,
    is_selected: bool,
    is_playing: bool,
    title: &'a str,
    liked: bool,
    subtitle: &'a str,
    right_label: &'a str,
    width: usize,
    stride: usize,
    dimmed_tags: bool,
}

/// Build a clean 2- or 3-row card `ListItem` matching the modern spacious list design:
/// - Row 0: `▌ 01  Title [tag] ♥                       04:29`
/// - Row 1: `▌     Artist · metadata` (full-width highlight with continuous left accent bar)
/// - Row 2 (when `stride >= 3`): subtle full-width hairline divider `────────`
fn build_card_list_item(spec: CardItemSpec<'_>, colors: &ThemeColors) -> ListItem<'static> {
    let w = spec.width;
    let bg_style = if spec.is_selected {
        Style::default().bg(colors.active_bg)
    } else {
        Style::default()
    };

    let bar_span = if spec.is_selected {
        Span::styled(
            "▌ ",
            bg_style.fg(colors.accent).add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled("  ", bg_style)
    };

    let idx_str = if spec.is_playing {
        "♪   ".to_string()
    } else {
        format!("{:02}  ", spec.index + 1)
    };
    let idx_w = Line::from(idx_str.as_str()).width();
    let idx_style = if spec.is_playing || spec.is_selected {
        bg_style.fg(colors.accent).add_modifier(Modifier::BOLD)
    } else {
        bg_style.fg(colors.text_muted)
    };

    let right_text = format!(" {} ", spec.right_label);
    let right_w = Line::from(right_text.as_str()).width();
    let right_style = bg_style.fg(if spec.is_selected {
        colors.text_secondary
    } else {
        colors.text_muted
    });

    let title_style = if spec.is_playing {
        bg_style.fg(colors.accent).add_modifier(Modifier::BOLD)
    } else if spec.is_selected {
        bg_style.fg(colors.active_fg).add_modifier(Modifier::BOLD)
    } else {
        bg_style.fg(colors.text)
    };
    let tag_style = bg_style.fg(if spec.is_selected {
        colors.text_secondary
    } else {
        colors.text_muted
    });
    let heart_style = bg_style.fg(colors.accent);

    let title_w = w.saturating_sub(2 + idx_w + right_w);
    let mut row0_spans = vec![bar_span.clone(), Span::styled(idx_str, idx_style)];
    if spec.dimmed_tags {
        let dummy = Track {
            id: bilimusic_core::models::TrackId::new("", ""),
            title: spec.title.to_string(),
            artist: bilimusic_core::models::Artist {
                id: None,
                name: String::new(),
            },
            duration_secs: 0,
            cover_url: String::new(),
            page_count: 1,
            part_title: None,
        };
        row0_spans.extend(build_aligned_title_spans(
            &dummy,
            spec.liked,
            false,
            title_w,
            title_style,
            tag_style,
            heart_style,
        ));
    } else {
        let heart_w = if spec.liked { 2 } else { 0 };
        let clean = truncate_to_width(spec.title, title_w.saturating_sub(heart_w));
        let clean_w = Line::from(clean.as_str()).width();
        row0_spans.push(Span::styled(clean, title_style));
        let mut used = clean_w;
        if spec.liked && used + 2 <= title_w {
            row0_spans.push(Span::styled(" ♥", heart_style));
            used += 2;
        }
        if used < title_w {
            row0_spans.push(Span::styled(" ".repeat(title_w - used), bg_style));
        }
    }
    row0_spans.push(Span::styled(right_text, right_style));

    if spec.stride <= 1 {
        return ListItem::new(Line::from(row0_spans)).style(bg_style);
    }

    let indent = " ".repeat(idx_w);
    let sub_budget = w.saturating_sub(2 + idx_w + 1);
    let sub_trunc = truncate_to_width(spec.subtitle, sub_budget);
    let sub_w = Line::from(sub_trunc.as_str()).width();
    let sub_pad = w.saturating_sub(2 + idx_w + sub_w);
    let sub_style = bg_style.fg(if spec.is_selected {
        colors.text_secondary
    } else {
        colors.text_muted
    });

    let row1 = Line::from(vec![
        bar_span,
        Span::styled(indent, bg_style),
        Span::styled(sub_trunc, sub_style),
        Span::styled(" ".repeat(sub_pad), bg_style),
    ]);

    let mut lines = vec![Line::from(row0_spans), row1];
    if spec.stride >= 3 {
        let div_fg = if colors.native_ansi {
            colors.border
        } else {
            lerp_color(colors.surface, colors.border, 0.45)
        };
        lines.push(Line::from(Span::styled(
            "─".repeat(w),
            Style::default().fg(div_fg),
        )));
    }
    ListItem::new(lines)
}

#[allow(clippy::too_many_arguments)]
fn render_track_table(
    frame: &mut Frame<'_>,
    header_area: Option<Rect>,
    list_area: Rect,
    scroll_offset: usize,
    tracks: &[Track],
    selected: Option<usize>,
    playing_index_override: Option<usize>,
    app: &App,
    colors: &ThemeColors,
) {
    let w = list_area.width as usize;
    if w < 10 || list_area.height == 0 {
        return;
    }

    let stride = if list_area.height >= 6 { 3 } else { 1 };
    let vis_items = (list_area.height as usize / stride).max(1);

    if let Some(hdr) = header_area {
        let left_text = format!(" 列表  共 {} 首", tracks.len());
        let right_text = "时长 ";
        let left_w = Line::from(left_text.as_str()).width();
        let right_w = Line::from(right_text).width();
        let gap = w.saturating_sub(left_w + right_w);
        let hline = Line::from(vec![
            Span::styled(
                left_text,
                Style::default()
                    .fg(colors.text_secondary)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" ".repeat(gap)),
            Span::styled(right_text, Style::default().fg(colors.text_muted)),
        ]);
        frame.render_widget(Paragraph::new(hline), hdr);
    }

    let show_part = playing_index_override.is_some();
    let items: Vec<ListItem<'_>> = tracks
        .iter()
        .skip(scroll_offset)
        .take(vis_items)
        .enumerate()
        .map(|(visible_i, track)| {
            let idx = scroll_offset + visible_i;
            let is_sel = selected == Some(idx);
            let is_playing = match playing_index_override {
                Some(pi) => pi == idx,
                None => app
                    .playback
                    .current_track
                    .as_ref()
                    .is_some_and(|t| t.id == track.id),
            };
            let is_liked = app.liked_keys.contains(&track.id);
            let title_owned = if show_part {
                if let Some(part) = track.part_title.as_deref().filter(|p| !p.trim().is_empty()) {
                    format!("{} [{}]", track.title, part)
                } else {
                    track.title.clone()
                }
            } else {
                track.title.clone()
            };

            let mut meta_parts = Vec::with_capacity(4);
            if !track.artist.name.trim().is_empty() {
                meta_parts.push(track.artist.name.clone());
            }
            if !track.id.bvid.trim().is_empty() {
                meta_parts.push(track.id.bvid.clone());
            }
            if track.page_count > 1 {
                meta_parts.push(format!("共 {}P", track.page_count));
            }
            if is_liked {
                meta_parts.push("♥ 已收藏".to_string());
            }
            let subtitle = meta_parts.join("  ·  ");
            let dur = format_secs(track.duration_secs);

            build_card_list_item(
                CardItemSpec {
                    index: idx,
                    is_selected: is_sel,
                    is_playing,
                    title: &title_owned,
                    liked: is_liked,
                    subtitle: &subtitle,
                    right_label: &dur,
                    width: w,
                    stride,
                    dimmed_tags: true,
                },
                colors,
            )
        })
        .collect();

    frame.render_widget(List::new(items), list_area);
}

fn render_list_footer(frame: &mut Frame<'_>, area: Rect, text: &str, colors: &ThemeColors) {
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_to_width(&format!(" {text}"), area.width as usize),
            Style::default().fg(colors.text_muted),
        ))),
        area,
    );
}

fn render_search_view(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    if let Some(search_area) = regions.search_input {
        let prompt_border = if app.search_focused {
            colors.border_focused
        } else {
            colors.border
        };
        let label = if app.search_focused {
            " 搜索（回车提交，Esc 取消） "
        } else {
            " 搜索（按 / 输入关键词） "
        };
        let input_block = Block::default()
            .title(Span::styled(
                label,
                Style::default().fg(if app.search_focused {
                    colors.accent
                } else {
                    colors.text_secondary
                }),
            ))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(prompt_border));
        let inner = input_block.inner(search_area);
        let display = if app.search_query.is_empty() && !app.search_focused {
            Line::from(Span::styled(
                "输入歌名、歌手或 BV 号搜索哔哩哔哩音乐...",
                Style::default().fg(colors.text_muted),
            ))
        } else {
            Line::from(Span::styled(
                app.search_query.as_str(),
                Style::default().fg(colors.text),
            ))
        };
        frame.render_widget(input_block, search_area);
        frame.render_widget(Paragraph::new(display), inner);

        if app.search_focused && inner.width > 0 && inner.height > 0 {
            let prefix: String = app.search_query.chars().take(app.search_cursor).collect();
            let offset_w = Line::from(prefix).width() as u16;
            let cx = inner.x + offset_w.min(inner.width.saturating_sub(1));
            frame.set_cursor_position((cx, inner.y));
        }
    }

    if let Some(tab_area) = regions.sub_header {
        let mut spans = Vec::new();
        for (idx, &tab) in SearchTab::ALL.iter().enumerate() {
            if idx > 0 {
                spans.push(Span::raw(" "));
            }
            let active = app.search_tab == tab;
            let style = if active {
                Style::default()
                    .fg(colors.active_fg)
                    .bg(colors.active_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(colors.text_muted)
            };
            spans.push(Span::styled(format!(" {} ", tab.label()), style));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), tab_area);
    }

    if app.search_tab == SearchTab::Local {
        let matches = app.local_search_matches();
        if matches.is_empty() {
            let msg = if app.search_query.trim().is_empty() {
                " 本地歌单 / 我喜欢的 / 播放队列暂无已加载曲目（可先按 3 打开音乐库同步）。"
            } else {
                " 本地歌单中未找到匹配曲目，可按 [ 或 ] 切换「视频音乐」或「歌单/合集」在线搜索。"
            };
            frame.render_widget(
                Paragraph::new(msg).style(Style::default().fg(colors.text_muted)),
                regions.main_list,
            );
            return;
        }
        if let Some(hdr) = regions.table_header {
            let left_text = format!(" 我的歌单  共 {} 首", matches.len());
            let right_text = "时长 ";
            let w = hdr.width as usize;
            let gap = w.saturating_sub(
                Line::from(left_text.as_str()).width() + Line::from(right_text).width(),
            );
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        left_text,
                        Style::default()
                            .fg(colors.text_secondary)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" ".repeat(gap)),
                    Span::styled(right_text, Style::default().fg(colors.text_muted)),
                ])),
                hdr,
            );
        }

        let stride = regions.list_item_height.max(1) as usize;
        let vis_items = (regions.main_list.height as usize / stride).max(1);
        let w = regions.main_list.width as usize;
        let div_fg = if colors.native_ansi {
            colors.border
        } else {
            lerp_color(colors.surface, colors.border, 0.45)
        };
        let items: Vec<ListItem<'_>> = matches
            .iter()
            .skip(regions.list_scroll_offset)
            .take(vis_items)
            .enumerate()
            .map(|(visible_i, (track, src))| {
                let idx = regions.list_scroll_offset + visible_i;
                let is_sel = idx == app.search_local_selected;
                let is_playing = app
                    .playback
                    .current_track
                    .as_ref()
                    .is_some_and(|t| t.id == track.id);
                let is_liked = app.liked_keys.contains(&track.id);
                let bg_style = if is_sel {
                    Style::default().bg(colors.active_bg)
                } else {
                    Style::default()
                };
                let bar_span = if is_sel {
                    Span::styled(
                        "▌ ",
                        bg_style.fg(colors.accent).add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::styled("  ", bg_style)
                };
                let (src_icon, badge_inner, src_color) = match src {
                    LocalSearchSource::Liked => ("♥ ", "我喜欢的".to_string(), colors.error),
                    LocalSearchSource::Playlist(name) => (
                        "▤ ",
                        format!("歌单 · {}", truncate_to_width(name, 14)),
                        colors.warning,
                    ),
                    LocalSearchSource::SavedCollection(title) => (
                        "▤ ",
                        format!("收藏合集 · {}", truncate_to_width(title, 14)),
                        colors.accent,
                    ),
                    LocalSearchSource::FavFolder(title) => (
                        "★ ",
                        format!("收藏夹 · {}", truncate_to_width(title, 14)),
                        colors.accent_alt,
                    ),
                    LocalSearchSource::History => ("◷ ", "最近播放".to_string(), colors.text_secondary),
                    LocalSearchSource::Queue => ("▶ ", "播放队列".to_string(), colors.success),
                };
                let badge_text = format!("[{badge_inner}] ");
                let badge_style = bg_style.fg(src_color).add_modifier(Modifier::BOLD);
                let idx_str = if is_playing {
                    "♪  ".to_string()
                } else {
                    format!("{:02} ", idx + 1)
                };
                let idx_style = if is_playing || is_sel {
                    bg_style.fg(colors.accent).add_modifier(Modifier::BOLD)
                } else {
                    bg_style.fg(colors.text_muted)
                };
                let right_text = format!(" {} ", format_secs(track.duration_secs));
                let right_w = Line::from(right_text.as_str()).width();
                let right_style = bg_style.fg(if is_sel {
                    colors.text_secondary
                } else {
                    colors.text_muted
                });
                let title_style = if is_playing {
                    bg_style.fg(colors.accent).add_modifier(Modifier::BOLD)
                } else if is_sel {
                    bg_style.fg(colors.active_fg).add_modifier(Modifier::BOLD)
                } else {
                    bg_style.fg(colors.text)
                };
                let tag_style = bg_style.fg(if is_sel {
                    colors.text_secondary
                } else {
                    colors.text_muted
                });
                let heart_style = bg_style.fg(colors.accent);

                let prefix_w = 2
                    + Line::from(idx_str.as_str()).width()
                    + Line::from(src_icon).width()
                    + Line::from(badge_text.as_str()).width();
                let title_w = w.saturating_sub(prefix_w + right_w);
                let mut row0_spans = vec![
                    bar_span.clone(),
                    Span::styled(idx_str, idx_style),
                    Span::styled(src_icon, badge_style),
                    Span::styled(badge_text, badge_style),
                ];
                row0_spans.extend(build_aligned_title_spans(
                    track,
                    is_liked,
                    false,
                    title_w,
                    title_style,
                    tag_style,
                    heart_style,
                ));
                row0_spans.push(Span::styled(right_text, right_style));

                if stride <= 1 {
                    return ListItem::new(Line::from(row0_spans)).style(bg_style);
                }

                let mut meta_parts = Vec::with_capacity(3);
                if !track.artist.name.trim().is_empty() {
                    meta_parts.push(track.artist.name.clone());
                }
                if !track.id.bvid.trim().is_empty() {
                    meta_parts.push(track.id.bvid.clone());
                }
                if is_liked {
                    meta_parts.push("♥ 已收藏".to_string());
                }
                let subtitle = meta_parts.join("  ·  ");
                let indent_w = 3usize;
                let sub_budget = w.saturating_sub(2 + indent_w + 1);
                let sub_trunc = truncate_to_width(&subtitle, sub_budget);
                let sub_w = Line::from(sub_trunc.as_str()).width();
                let sub_pad = w.saturating_sub(2 + indent_w + sub_w);
                let sub_style = bg_style.fg(if is_sel {
                    colors.text_secondary
                } else {
                    colors.text_muted
                });
                let row1 = Line::from(vec![
                    bar_span,
                    Span::styled(" ".repeat(indent_w), bg_style),
                    Span::styled(sub_trunc, sub_style),
                    Span::styled(" ".repeat(sub_pad), bg_style),
                ]);

                let mut lines = vec![Line::from(row0_spans), row1];
                if stride >= 3 {
                    lines.push(Line::from(Span::styled(
                        "─".repeat(w),
                        Style::default().fg(div_fg),
                    )));
                }
                ListItem::new(lines)
            })
            .collect();
        frame.render_widget(List::new(items), regions.main_list);
        if let Some(footer_area) = regions.list_footer {
            render_list_footer(
                frame,
                footer_area,
                &format!("我的歌单共匹配 {} 首   [回车] 播放  [a] 入队", matches.len()),
                colors,
            );
        }
        return;
    }

    if app.search_loading {
        let msg = if app.search_tab == SearchTab::Playlist {
            " 正在检索包含该歌曲的 UP 主合集与多 P 歌单..."
        } else {
            " 正在搜索哔哩哔哩..."
        };
        frame.render_widget(
            Paragraph::new(msg).style(Style::default().fg(colors.accent_alt)),
            regions.main_list,
        );
        return;
    }

    if app.search_tab == SearchTab::Playlist {
        render_search_collections_view(frame, regions, app, colors);
        return;
    }

    if app.search_results.is_empty() {
        render_search_empty_state(frame, regions, app, colors);
        return;
    }

    render_track_table(
        frame,
        regions.table_header,
        regions.main_list,
        regions.list_scroll_offset,
        &app.search_results,
        Some(app.search_selected),
        None,
        app,
        colors,
    );

    if let Some(footer_area) = regions.list_footer {
        let kind = app.search_tab.label();
        render_list_footer(
            frame,
            footer_area,
            &format!("{kind} · 第 {} 页 · 共 {} 首", app.search_page, app.search_results.len()),
            colors,
        );
    }
}

fn render_search_collections_view(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    if let Some(col) = &app.search_active_collection {
        if let Some(hdr) = regions.table_header {
            let left = format!(
                " ◀ {} · UP 主：{} · 共 {} 首",
                col.title,
                col.owner.name,
                col.tracks.len()
            );
            let right = "[Esc] 返回合集 ";
            let w = hdr.width as usize;
            let right_w = Line::from(right).width();
            let left_trunc = truncate_to_width(&left, w.saturating_sub(right_w + 1));
            let gap = w.saturating_sub(Line::from(left_trunc.as_str()).width() + right_w);
            let line = Line::from(vec![
                Span::styled(
                    left_trunc,
                    Style::default()
                        .fg(colors.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" ".repeat(gap)),
                Span::styled(right, Style::default().fg(colors.text_muted)),
            ]);
            frame.render_widget(Paragraph::new(line), hdr);
        }

        render_track_table(
            frame,
            None,
            regions.main_list,
            regions.list_scroll_offset,
            &col.tracks,
            Some(app.search_collection_track_selected),
            None,
            app,
            colors,
        );

        if let Some(footer_area) = regions.list_footer {
            render_list_footer(
                frame,
                footer_area,
                &format!(
                    "{} · {} · 共 {} 首   [回车]从此处播整集  [A]从头播整集  [s]顺序/循环/随机  [Esc]返回",
                    col.kind.label(),
                    col.title,
                    col.tracks.len()
                ),
                colors,
            );
        }
        return;
    }

    if app.search_collections.is_empty() {
        let hint = if app.search_query.trim().is_empty() {
            " 按 / 输入歌名或歌手，检索包含该歌曲的 B 站 UP 主合集与多 P 歌单。"
        } else {
            " 未找到包含该歌曲的 UP 主合集，可按 / 换关键词或按 [ 切到「视频音乐」。"
        };
        frame.render_widget(
            Paragraph::new(hint).style(Style::default().fg(colors.text_muted)),
            regions.main_list,
        );
        return;
    }

    if let Some(hdr) = regions.table_header {
        let left = format!(" 合集  共 {} 个", app.search_collections.len());
        let right = "曲目数 ";
        let gap = (hdr.width as usize)
            .saturating_sub(Line::from(left.as_str()).width() + Line::from(right).width());
        let line = Line::from(vec![
            Span::styled(
                left,
                Style::default()
                    .fg(colors.text_secondary)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" ".repeat(gap)),
            Span::styled(right, Style::default().fg(colors.text_muted)),
        ]);
        frame.render_widget(Paragraph::new(line), hdr);
    }

    let stride = regions.list_item_height.max(1) as usize;
    let vis_items = (regions.main_list.height as usize / stride).max(1);
    let w = regions.main_list.width as usize;
    let items: Vec<ListItem<'_>> = app
        .search_collections
        .iter()
        .skip(regions.list_scroll_offset)
        .take(vis_items)
        .enumerate()
        .map(|(visible_i, col)| {
            let idx = regions.list_scroll_offset + visible_i;
            let is_sel = idx == app.search_collection_selected;
            let preview = col
                .tracks
                .first()
                .map(|t| format!("含：{}", t.title))
                .unwrap_or_default();
            let subtitle = if preview.is_empty() {
                format!("UP 主：{}  ·  {}", col.owner.name, col.kind.label())
            } else {
                format!("UP 主：{}  ·  {}  ·  {preview}", col.owner.name, col.kind.label())
            };
            let right = format!("{} 首 ›", col.tracks.len());
            build_collection_card_item(
                CollectionCardSpec {
                    is_selected: is_sel,
                    badge: col.kind.label(),
                    title: &col.title,
                    liked: app.saved_collection_ids.contains(&col.id),
                    subtitle: &subtitle,
                    right_label: &right,
                    width: w,
                    stride,
                },
                colors,
            )
        })
        .collect();
    frame.render_widget(List::new(items), regions.main_list);

    if let Some(footer_area) = regions.list_footer {
        render_list_footer(
            frame,
            footer_area,
            &format!(
                "歌单/合集 · 第 {} 页 · 共 {} 个合集   [回车]展开选歌  [A]整集播放  [f/F]收藏合集  [s]顺序/循环/随机",
                app.search_page,
                app.search_collections.len()
            ),
            colors,
        );
    }
}

fn render_recent_searches_row(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    colors: &ThemeColors,
) {
    let mut spans = vec![Span::styled(
        " 最近搜索：",
        Style::default()
            .fg(colors.text_secondary)
            .add_modifier(Modifier::BOLD),
    )];
    for (i, q) in app.recent_searches.iter().take(6).enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(
            format!(" {q} "),
            Style::default()
                .fg(colors.accent_alt)
                .bg(if colors.native_ansi {
                    Color::Reset
                } else {
                    colors.surface
                }),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_search_empty_state(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    if app.search_showing_hot_tracks() {
        if let Some(recent_area) = regions.search_recent_area {
            render_recent_searches_row(frame, recent_area, app, colors);
        }
        if let Some(hot_hdr) = regions.search_hot_header {
            let left_label = format!(" 热门推荐  ·  共 {} 首", app.toplist_tracks.len());
            let right_label = "时长 ";
            let gap = (hot_hdr.width as usize).saturating_sub(
                Line::from(left_label.as_str()).width() + Line::from(right_label).width(),
            );
            let section_line = Line::from(vec![
                Span::styled(
                    " 热门推荐",
                    Style::default()
                        .fg(colors.text)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  ·  共 {} 首", app.toplist_tracks.len()),
                    Style::default().fg(colors.text_muted),
                ),
                Span::raw(" ".repeat(gap)),
                Span::styled(right_label, Style::default().fg(colors.text_muted)),
            ]);
            frame.render_widget(Paragraph::new(section_line), hot_hdr);
        }
        render_track_table(
            frame,
            regions.table_header,
            regions.main_list,
            regions.list_scroll_offset,
            &app.toplist_tracks,
            Some(app.search_empty_selected),
            None,
            app,
            colors,
        );
        if let Some(footer_area) = regions.list_footer {
            render_list_footer(
                frame,
                footer_area,
                &format!("共 {} 首 · 热门推荐", app.toplist_tracks.len()),
                colors,
            );
        }
        return;
    }

    let area = regions.main_list;
    if area.height == 0 || area.width == 0 {
        return;
    }

    let mut cur_y = area.y;
    let bottom_y = area.y + area.height;
    if !app.recent_searches.is_empty() && cur_y < bottom_y {
        render_recent_searches_row(frame, Rect::new(area.x, cur_y, area.width, 1), app, colors);
        cur_y += 2;
    }

    if cur_y < bottom_y {
        let hint = vec![
            Line::from(Span::styled(
                " 按 / 输入关键词搜索哔哩哔哩音乐",
                Style::default().fg(colors.text_secondary),
            )),
            Line::from(Span::styled(
                " 支持歌名、歌手、UP 主或 BV 号，按 ? 查看完整快捷键。",
                Style::default().fg(colors.text_muted),
            )),
        ];
        frame.render_widget(
            Paragraph::new(hint),
            Rect::new(area.x, cur_y, area.width, bottom_y - cur_y),
        );
    }
}

fn render_queue_view(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    if let Some(hdr) = regions.panel_header {
        let title = Line::from(vec![
            Span::styled(
                " 播放队列",
                Style::default()
                    .fg(colors.text)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  · {} 首", app.queue.len()),
                Style::default().fg(colors.text_muted),
            ),
        ]);
        frame.render_widget(Paragraph::new(title), hdr);
    }

    if app.queue.is_empty() {
        frame.render_widget(
            Paragraph::new(" 播放队列为空，在发现或搜索页按 a 可将歌曲加入队列。")
                .style(Style::default().fg(colors.text_muted)),
            regions.main_list,
        );
        return;
    }

    render_track_table(
        frame,
        regions.table_header,
        regions.main_list,
        regions.list_scroll_offset,
        &app.queue,
        Some(app.queue_selected),
        app.current_index,
        app,
        colors,
    );

    if let Some(footer_area) = regions.list_footer {
        render_list_footer(
            frame,
            footer_area,
            &format!("共 {} 首   [J/K] 调整顺序  [d] 移除  [C] 清空", app.queue.len()),
            colors,
        );
    }
}

fn render_multip_view(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    if let Some(hdr) = regions.panel_header {
        let video_title = app
            .multip_track
            .as_ref()
            .map(|t| t.title.as_str())
            .unwrap_or("未选择视频");
        let line = Line::from(vec![
            Span::styled(
                " 视频分集",
                Style::default()
                    .fg(colors.text)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  — {video_title}"),
                Style::default().fg(colors.text_secondary),
            ),
        ]);
        frame.render_widget(Paragraph::new(line), hdr);
    }

    if app.multip_loading {
        frame.render_widget(
            Paragraph::new(" 正在加载视频分集...")
                .style(Style::default().fg(colors.accent_alt)),
            regions.main_list,
        );
        return;
    }
    if app.multip_pages.is_empty() {
        let hint = if app.multip_track.is_some() {
            " 未找到分集，按 r 重试或按 Esc 返回。"
        } else {
            " 在搜索或播放队列中选中视频后，按 P 查看分集。"
        };
        frame.render_widget(
            Paragraph::new(hint).style(Style::default().fg(colors.text_muted)),
            regions.main_list,
        );
        return;
    }

    let stride = regions.list_item_height.max(1) as usize;
    let vis_items = (regions.main_list.height as usize / stride).max(1);
    let w = regions.main_list.width as usize;
    let total_pages = app.multip_pages.len();
    let artist_name = app
        .multip_track
        .as_ref()
        .map(|t| t.artist.name.as_str())
        .unwrap_or("");
    let items: Vec<ListItem<'_>> = app
        .multip_pages
        .iter()
        .skip(regions.list_scroll_offset)
        .take(vis_items)
        .enumerate()
        .map(|(visible_i, page)| {
            let idx = regions.list_scroll_offset + visible_i;
            let is_sel = idx == app.multip_selected;
            let is_playing = app
                .multip_track
                .as_ref()
                .zip(app.playback.current_track.as_ref())
                .is_some_and(|(base, cur)| cur.id.bvid == base.id.bvid && cur.id.cid == page.cid);
            let sub = if artist_name.is_empty() {
                format!("第 {} / {} 分集", page.page, total_pages)
            } else {
                format!("{artist_name}  ·  第 {} / {} 分集", page.page, total_pages)
            };
            let dur = format_secs(page.duration_secs);
            build_card_list_item(
                CardItemSpec {
                    index: idx,
                    is_selected: is_sel,
                    is_playing,
                    title: &page.part,
                    liked: false,
                    subtitle: &sub,
                    right_label: &dur,
                    width: w,
                    stride,
                    dimmed_tags: true,
                },
                colors,
            )
        })
        .collect();
    frame.render_widget(List::new(items), regions.main_list);
    if let Some(footer_area) = regions.list_footer {
        render_list_footer(
            frame,
            footer_area,
            &format!("共 {} 个分集   [回车]从此处播整集  [A]从头播整集  [Esc] 返回", app.multip_pages.len()),
            colors,
        );
    }
}

fn format_listening_duration(total_ms: u64) -> String {
    let total_mins = total_ms / 60_000;
    if total_mins >= 60 {
        let hours = total_ms as f64 / 3_600_000.0;
        format!("{hours:.1} 小时")
    } else if total_mins > 0 {
        format!("{total_mins} 分钟")
    } else if total_ms > 0 {
        format!("{} 秒", total_ms / 1000)
    } else {
        "0.0 小时".into()
    }
}

fn format_kpi_hours(total_ms: u64) -> String {
    let total_mins = total_ms / 60_000;
    if total_mins >= 60 {
        format!("{:.1}h", total_ms as f64 / 3_600_000.0)
    } else if total_mins > 0 {
        format!("{total_mins}m")
    } else {
        "0.0h".into()
    }
}

fn render_account_view(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    let surface_style = if colors.native_ansi {
        Style::default()
    } else {
        Style::default().bg(colors.surface)
    };
    let div_fg = if colors.native_ansi {
        colors.border
    } else {
        lerp_color(colors.surface, colors.border, 0.45)
    };

    // Left column: 账号信息 + 听歌总览 (3-col KPI + 近7日活跃度) + 听歌年度标签 (2×2徽章 + 时段分布)
    if let Some(left_area) = regions.account_left {
        let stats = &app.listening_stats;
        if left_area.height >= 24 && left_area.width >= 26 {
            let lchunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(8),  // 账号信息 (pixel avatar + info)
                    Constraint::Length(1),  // gap
                    Constraint::Length(13), // 听歌总览 (3-col KPI + 7-day bar chart)
                    Constraint::Length(1),  // gap
                    Constraint::Min(9),     // 听歌年度标签 (2x2 tags + 时段分布)
                ])
                .split(left_area);

            // ── 1. 账号信息卡片 ──
            let acc_block = Block::default()
                .title(Span::styled(
                    " 账号信息 ",
                    Style::default()
                        .fg(colors.accent)
                        .add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(colors.border))
                .style(surface_style);
            let acc_inner = acc_block.inner(lchunks[0]);
            frame.render_widget(acc_block, lchunks[0]);

            if acc_inner.width >= 24 && acc_inner.height >= 5 {
                // Full 4-row-tall 1:1 square corner-bracketed avatar box (12 cols × 4 rows, aligned with the 4 info lines)
                let bx = acc_inner.x + 1;
                let by = acc_inner.y + 1;
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled("┌", Style::default().fg(colors.border)),
                        Span::raw("          "),
                        Span::styled("┐", Style::default().fg(colors.border)),
                    ])),
                    Rect::new(bx, by, 12.min(acc_inner.width), 1),
                );
                if !app.kitty_graphics {
                    let fallback = vec![
                        Line::from(Span::styled("   ╭──╮   ", Style::default().fg(colors.accent_alt))),
                        Line::from(Span::styled("  ▐•  •▌  ", Style::default().fg(colors.accent))),
                        Line::from(Span::styled("  ▐ ╰╯ ▌  ", Style::default().fg(colors.accent))),
                        Line::from(Span::styled("   ▀▀▀▀   ", Style::default().fg(colors.accent_alt))),
                    ];
                    frame.render_widget(
                        Paragraph::new(fallback),
                        Rect::new(bx + 1, by, 10.min(acc_inner.width.saturating_sub(2)), 4),
                    );
                }
                if acc_inner.height >= 5 {
                    frame.render_widget(
                        Paragraph::new(Line::from(vec![
                            Span::styled("└", Style::default().fg(colors.border)),
                            Span::raw("          "),
                            Span::styled("┘", Style::default().fg(colors.border)),
                        ])),
                        Rect::new(bx, by + 3, 12.min(acc_inner.width), 1),
                    );
                }

                // Right info next to full-height square avatar
                let ix = bx + 14;
                let iw = (acc_inner.x + acc_inner.width).saturating_sub(ix);
                if iw >= 8 {
                    let mut info_lines = Vec::new();
                    if app.auth_status.logged_in {
                        info_lines.push(Line::from(Span::styled(
                            truncate_to_width(
                                app.auth_status.username.as_deref().unwrap_or("已登录"),
                                iw as usize,
                            ),
                            Style::default()
                                .fg(colors.accent_alt)
                                .add_modifier(Modifier::BOLD),
                        )));
                        if let Some(uid) = &app.auth_status.uid {
                            info_lines.push(Line::from(vec![
                                Span::styled("UID  ", Style::default().fg(colors.text_muted)),
                                Span::styled(
                                    uid.as_str(),
                                    Style::default().fg(colors.text_secondary),
                                ),
                            ]));
                        }
                        info_lines.push(Line::from(vec![
                            Span::styled("头像 ", Style::default().fg(colors.text_muted)),
                            Span::styled(
                                app.config.avatar_style.label(),
                                Style::default().fg(colors.accent),
                            ),
                            Span::styled(" [a]", Style::default().fg(colors.text_muted)),
                        ]));
                        info_lines.push(Line::from(Span::styled(
                            truncate_to_width("[u] 扫码  [S] 短信  [L] 退出", iw as usize),
                            Style::default().fg(colors.text_muted),
                        )));
                    } else {
                        info_lines.push(Line::from(Span::styled(
                            "游客模式",
                            Style::default()
                                .fg(colors.warning)
                                .add_modifier(Modifier::BOLD),
                        )));
                        info_lines.push(Line::from(vec![
                            Span::styled("头像 ", Style::default().fg(colors.text_muted)),
                            Span::styled(
                                app.config.avatar_style.label(),
                                Style::default().fg(colors.accent),
                            ),
                            Span::styled(" [a]", Style::default().fg(colors.text_muted)),
                        ]));
                        info_lines.push(Line::from(""));
                        info_lines.push(Line::from(Span::styled(
                            truncate_to_width("[u] 扫码登录  [S] 短信登录", iw as usize),
                            Style::default().fg(colors.text_secondary),
                        )));
                    }
                    frame.render_widget(
                        Paragraph::new(info_lines),
                        Rect::new(ix, by, iw, acc_inner.height.saturating_sub(1)),
                    );
                }
            }

            // ── 2. 听歌总览卡片（3列KPI + 近7日活跃度柱状图）──
            let stat_block = Block::default()
                .title(Span::styled(
                    " 听歌总览 ",
                    Style::default()
                        .fg(colors.accent)
                        .add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(colors.border))
                .style(surface_style);
            let stat_inner = stat_block.inner(lchunks[2]);
            frame.render_widget(stat_block, lchunks[2]);

            if stat_inner.height >= 9 && stat_inner.width >= 20 {
                let sw = stat_inner.width;
                let col_w = sw / 3;
                let kpi_items = [
                    (format_kpi_hours(stats.total_listened_ms), "累计时长", colors.accent_alt),
                    (format!("{}次", stats.total_plays), "有效听歌", colors.accent),
                    (format!("{}首", stats.unique_tracks), "曲目", colors.text),
                ];
                for (i, (val, lbl, col)) in kpi_items.iter().enumerate() {
                    let cx = stat_inner.x + (i as u16) * col_w;
                    let cw = if i == 2 {
                        (stat_inner.x + sw).saturating_sub(cx)
                    } else {
                        col_w
                    };
                    frame.render_widget(
                        Paragraph::new(Line::from(Span::styled(
                            val.as_str(),
                            Style::default().fg(*col).add_modifier(Modifier::BOLD),
                        )))
                        .alignment(Alignment::Center),
                        Rect::new(cx, stat_inner.y + 1, cw, 1),
                    );
                    frame.render_widget(
                        Paragraph::new(Line::from(Span::styled(
                            *lbl,
                            Style::default().fg(colors.text_muted),
                        )))
                        .alignment(Alignment::Center),
                        Rect::new(cx, stat_inner.y + 2, cw, 1),
                    );
                    if i < 2 {
                        let sep_x = cx + col_w;
                        if sep_x < stat_inner.x + sw {
                            for dy in 1..=2 {
                                frame.render_widget(
                                    Paragraph::new(Span::styled(
                                        "│",
                                        Style::default().fg(div_fg),
                                    )),
                                    Rect::new(sep_x, stat_inner.y + dy, 1, 1),
                                );
                            }
                        }
                    }
                }

                // Divider + "近7日活跃度"
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        "─".repeat(sw as usize),
                        Style::default().fg(div_fg),
                    )),
                    Rect::new(stat_inner.x, stat_inner.y + 4, sw, 1),
                );
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        " 近7日活跃度",
                        Style::default().fg(colors.text_secondary),
                    )),
                    Rect::new(stat_inner.x, stat_inner.y + 5, sw, 1),
                );

                // 7-day stacked bar chart (rows y+6..=y+9 for 4 levels, y+10 for 周一..周日)
                let days = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
                let max_day = stats.weekly_daily_counts.iter().copied().max().unwrap_or(0);
                let chart_y = stat_inner.y + 6;
                let slot_w = (sw / 7).max(4);
                let total_chart_w = slot_w * 7;
                let chart_x0 = stat_inner.x + sw.saturating_sub(total_chart_w) / 2;

                for (d, &day_lbl) in days.iter().enumerate() {
                    let cnt = stats.weekly_daily_counts[d];
                    let level = if max_day == 0 || cnt == 0 {
                        0usize
                    } else {
                        (((cnt as f64 / max_day as f64) * 4.0).ceil() as usize).clamp(1, 4)
                    };
                    let dx = chart_x0 + (d as u16) * slot_w;
                    for row in 0..4usize {
                        let lvl_from_bot = 4 - row; // top=4, bottom=1
                        let bar_y = chart_y + row as u16;
                        if bar_y >= stat_inner.y + stat_inner.height.saturating_sub(1) {
                            continue;
                        }
                        if lvl_from_bot <= level {
                            let col = if lvl_from_bot >= 3 {
                                colors.accent
                            } else {
                                colors.accent_alt
                            };
                            frame.render_widget(
                                Paragraph::new(Span::styled("███", Style::default().fg(col)))
                                    .alignment(Alignment::Center),
                                Rect::new(dx, bar_y, slot_w, 1),
                            );
                        }
                    }
                    let lbl_y = (chart_y + 4).min(stat_inner.y + stat_inner.height - 1);
                    frame.render_widget(
                        Paragraph::new(Span::styled(
                            day_lbl,
                            Style::default().fg(colors.text_muted),
                        ))
                        .alignment(Alignment::Center),
                        Rect::new(dx, lbl_y, slot_w, 1),
                    );
                }
            }

            // ── 3. 听歌年度标签卡片（2×2徽章 + 时段分布）──
            let tag_block = Block::default()
                .title(Span::styled(
                    " 听歌年度标签 ",
                    Style::default()
                        .fg(colors.accent)
                        .add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(colors.border))
                .style(surface_style);
            let tag_inner = tag_block.inner(lchunks[4]);
            frame.render_widget(tag_block, lchunks[4]);

            if tag_inner.height >= 4 && tag_inner.width >= 18 {
                let tw = tag_inner.width;
                if stats.annual_tags.is_empty() {
                    frame.render_widget(
                        Paragraph::new(Line::from(Span::styled(
                            " 完整收听歌曲满 30 秒后自动生成年度标签。",
                            Style::default().fg(colors.text_muted),
                        )))
                        .wrap(Wrap { trim: true }),
                        Rect::new(tag_inner.x, tag_inner.y + 1, tw, 2),
                    );
                } else {
                    // Render tags in 2-per-row compact pill grid
                    for (pair_idx, pair) in stats.annual_tags.chunks(2).take(2).enumerate() {
                        let ty = tag_inner.y + 1 + (pair_idx as u16) * 2;
                        if ty >= tag_inner.y + tag_inner.height {
                            break;
                        }
                        let mut spans = vec![Span::raw(" ")];
                        for (j, tag) in pair.iter().enumerate() {
                            if j > 0 {
                                spans.push(Span::raw("  "));
                            }
                            let (icon, col) = match tag.category.as_str() {
                                "time" => ("◷", colors.accent),
                                "habit" => ("♥", colors.accent_alt),
                                "artist" => ("★", colors.warning),
                                _ => ("◆", colors.success),
                            };
                            spans.push(Span::styled(
                                format!(" {icon} {} ", tag.label),
                                Style::default()
                                    .fg(col)
                                    .bg(colors.active_bg)
                                    .add_modifier(Modifier::BOLD),
                            ));
                        }
                        frame.render_widget(
                            Paragraph::new(Line::from(spans)),
                            Rect::new(tag_inner.x, ty, tw, 1),
                        );
                    }
                }

                // 时段分布 (bottom 4 rows inside tag card when tall enough)
                if tag_inner.height >= 9 {
                    let dist_y = tag_inner.y + tag_inner.height - 4;
                    frame.render_widget(
                        Paragraph::new(Span::styled(
                            "─".repeat(tw as usize),
                            Style::default().fg(div_fg),
                        )),
                        Rect::new(tag_inner.x, dist_y, tw, 1),
                    );
                    frame.render_widget(
                        Paragraph::new(Span::styled(
                            " 时段分布",
                            Style::default().fg(colors.text_secondary),
                        )),
                        Rect::new(tag_inner.x, dist_y + 1, tw, 1),
                    );

                    let half_w = tw / 2;
                    let pcts = stats.time_distribution_pct;
                    let make_bar = |pct: u8, col: Color| -> Vec<Span<'static>> {
                        let blocks = ((pct as usize + 6) / 13).min(7);
                        let filled = if pct > 0 { blocks.max(1) } else { 0 };
                        vec![Span::styled(
                            "▰".repeat(filled),
                            Style::default().fg(col),
                        )]
                    };
                    // Row 1: 晨 (left) + 昼 (right)
                    let mut r1_l = vec![
                        Span::styled(" 晨 ", Style::default().fg(colors.text_muted)),
                        Span::styled(format!("{:>2}% ", pcts[0]), Style::default().fg(colors.text_secondary)),
                    ];
                    r1_l.extend(make_bar(pcts[0], colors.accent_alt));
                    frame.render_widget(
                        Paragraph::new(Line::from(r1_l)),
                        Rect::new(tag_inner.x, dist_y + 2, half_w, 1),
                    );
                    let mut r1_r = vec![
                        Span::styled(" 昼 ", Style::default().fg(colors.text_muted)),
                        Span::styled(format!("{:>2}% ", pcts[1]), Style::default().fg(colors.text_secondary)),
                    ];
                    r1_r.extend(make_bar(pcts[1], colors.accent));
                    frame.render_widget(
                        Paragraph::new(Line::from(r1_r)),
                        Rect::new(tag_inner.x + half_w, dist_y + 2, tw - half_w, 1),
                    );

                    // Row 2: 昏 (left) + 夜 (right)
                    let mut r2_l = vec![
                        Span::styled(" 昏 ", Style::default().fg(colors.text_muted)),
                        Span::styled(format!("{:>2}% ", pcts[2]), Style::default().fg(colors.text_secondary)),
                    ];
                    r2_l.extend(make_bar(pcts[2], colors.accent_alt));
                    frame.render_widget(
                        Paragraph::new(Line::from(r2_l)),
                        Rect::new(tag_inner.x, dist_y + 3, half_w, 1),
                    );
                    let mut r2_r = vec![
                        Span::styled(" 夜 ", Style::default().fg(colors.text_muted)),
                        Span::styled(format!("{:>2}% ", pcts[3]), Style::default().fg(colors.text_secondary)),
                    ];
                    r2_r.extend(make_bar(pcts[3], colors.accent));
                    frame.render_widget(
                        Paragraph::new(Line::from(r2_r)),
                        Rect::new(tag_inner.x + half_w, dist_y + 3, tw - half_w, 1),
                    );
                }
            }
        } else {
            // Compact summary card on short/narrow terminals
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(colors.border))
                .style(surface_style);
            let inner = block.inner(left_area);
            frame.render_widget(block, left_area);
            let who = if app.auth_status.logged_in {
                format!(
                    "● {}",
                    app.auth_status.username.as_deref().unwrap_or("已登录")
                )
            } else {
                "○ 未登录（按 u 扫码）".into()
            };
            let tags_joined: String = stats
                .annual_tags
                .iter()
                .map(|t| format!("[{}]", t.label))
                .collect::<Vec<_>>()
                .join(" ");
            let lines = vec![
                Line::from(Span::styled(
                    who,
                    Style::default()
                        .fg(colors.text)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    format!(
                        "累计 {} · {} 次 · {} 首歌",
                        format_listening_duration(stats.total_listened_ms),
                        stats.total_plays,
                        stats.unique_tracks
                    ),
                    Style::default().fg(colors.accent),
                )),
                Line::from(Span::styled(
                    if tags_joined.is_empty() {
                        "年度标签：听歌满 30 秒后自动生成".into()
                    } else {
                        format!("年度标签：{tags_joined}")
                    },
                    Style::default().fg(colors.accent_alt),
                )),
            ];
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
        }
    }

    // ── Right column: Ranking tabs + right-aligned 30s note + Table header + Ranking cards ──
    if let Some(sub) = regions.sub_header {
        let mut spans = Vec::new();
        let mut left_w = 0usize;
        for (i, &tab) in RankingTab::ALL.iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw(" "));
                left_w += 1;
            }
            let active = app.ranking_tab == tab;
            let lbl = format!(" {} ", tab.label());
            left_w += Line::from(lbl.as_str()).width();
            let style = if active {
                Style::default()
                    .fg(colors.active_fg)
                    .bg(colors.active_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(colors.text_muted)
            };
            spans.push(Span::styled(lbl, style));
        }
        let right_note = "单次收听满 30 秒计入统计 ";
        let right_w = Line::from(right_note).width();
        if (sub.width as usize) > left_w + right_w + 2 {
            let gap = (sub.width as usize).saturating_sub(left_w + right_w);
            spans.push(Span::raw(" ".repeat(gap)));
            spans.push(Span::styled(right_note, Style::default().fg(colors.text_muted)));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), sub);
    }

    if let Some(th) = regions.table_header {
        let w = th.width as usize;
        let left = "  #   曲目 / UP主";
        let right = "统计           次数 ";
        let gap = w.saturating_sub(Line::from(left).width() + Line::from(right).width());
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(left, Style::default().fg(colors.text_muted)),
                Span::raw(" ".repeat(gap)),
                Span::styled(right, Style::default().fg(colors.text_muted)),
            ])),
            Rect::new(th.x, th.y, th.width, 1),
        );
        if th.height >= 2 {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    "─".repeat(w),
                    Style::default().fg(colors.border),
                )),
                Rect::new(th.x, th.y + 1, th.width, 1),
            );
        }
    }

    if regions.main_list.height == 0 || regions.main_list.width < 12 {
        return;
    }

    if app.listening_stats_loading && app.active_ranking_entries().is_empty() {
        frame.render_widget(
            Paragraph::new(" 正在统计听歌排行...")
                .style(Style::default().fg(colors.accent_alt)),
            regions.main_list,
        );
        return;
    }

    let entries = app.active_ranking_entries();
    if entries.is_empty() {
        let msg = match app.ranking_tab {
            RankingTab::Weekly => " 最近 7 天暂无听歌排行记录，收听歌曲满 30 秒后自动上榜。",
            RankingTab::AllTime => " 暂无历史听歌排行记录，收听歌曲满 30 秒后自动上榜。",
        };
        frame.render_widget(
            Paragraph::new(msg).style(Style::default().fg(colors.text_muted)),
            regions.main_list,
        );
        return;
    }

    let stride = regions.list_item_height.max(1) as usize;
    let vis_items = (regions.main_list.height as usize / stride).max(1);
    let w = regions.main_list.width as usize;
    let max_plays = entries.first().map(|e| e.play_count).unwrap_or(1).max(1);
    let bar_cells: usize = if w >= 60 { 12 } else { 8 };

    let items: Vec<ListItem<'_>> = entries
        .iter()
        .skip(regions.list_scroll_offset)
        .take(vis_items)
        .enumerate()
        .map(|(visible_i, entry)| {
            let idx = regions.list_scroll_offset + visible_i;
            let is_sel = idx == app.ranking_selected;
            let is_playing = app
                .playback
                .current_track
                .as_ref()
                .is_some_and(|t| t.id == entry.track.id);
            let is_liked = app.liked_keys.contains(&entry.track.id);
            let bg_style = if is_sel {
                Style::default().bg(colors.active_bg)
            } else {
                Style::default()
            };
            let bar_span = if is_sel {
                Span::styled(
                    "▌ ",
                    bg_style.fg(colors.accent_alt).add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled("  ", bg_style)
            };

            let rank_str = format!("{:02}  ", idx + 1);
            let rank_col = match idx {
                0 => colors.warning,
                1 => colors.accent_alt,
                2 => colors.accent,
                _ => colors.text_muted,
            };
            let rank_style = bg_style.fg(rank_col).add_modifier(if idx < 3 || is_sel {
                Modifier::BOLD
            } else {
                Modifier::empty()
            });

            // Proportional solid heat bar + play count on the right (matching mockup!)
            let filled = (((entry.play_count as f64 / max_plays as f64) * bar_cells as f64).round()
                as usize)
                .clamp(1, bar_cells);
            let filled_str = "█".repeat(filled);
            let empty_str = "░".repeat(bar_cells - filled);
            let count_str = format!(" {:>3} 次  ", entry.play_count);
            let right_w = Line::from(count_str.as_str()).width() + bar_cells + 1;

            let title_style = if is_playing {
                bg_style.fg(colors.accent).add_modifier(Modifier::BOLD)
            } else if is_sel {
                bg_style.fg(colors.active_fg).add_modifier(Modifier::BOLD)
            } else {
                bg_style.fg(colors.text)
            };
            let tag_style = bg_style.fg(if is_sel {
                colors.text_secondary
            } else {
                colors.text_muted
            });
            let heart_style = bg_style.fg(colors.accent_alt);
            let idx_w = Line::from(rank_str.as_str()).width();
            let title_w = w.saturating_sub(2 + idx_w + right_w);

            let mut row0_spans = vec![bar_span.clone(), Span::styled(rank_str, rank_style)];
            row0_spans.extend(build_aligned_title_spans(
                &entry.track,
                is_liked,
                false,
                title_w,
                title_style,
                tag_style,
                heart_style,
            ));
            row0_spans.push(Span::styled(
                count_str,
                bg_style
                    .fg(rank_col)
                    .add_modifier(if idx < 3 { Modifier::BOLD } else { Modifier::empty() }),
            ));
            row0_spans.push(Span::styled(
                filled_str,
                bg_style.fg(if idx == 0 { colors.warning } else { colors.accent_alt }),
            ));
            row0_spans.push(Span::styled(
                format!("{empty_str} "),
                bg_style.fg(div_fg),
            ));

            if stride <= 1 {
                return ListItem::new(Line::from(row0_spans)).style(bg_style);
            }

            let listened_str = format_listening_duration(entry.total_listened_ms);
            let sub = format!(
                "{}  ·  累计听 {}  ·  {}",
                entry.track.artist.name,
                listened_str,
                format_secs(entry.track.duration_secs)
            );
            let sub_budget = w.saturating_sub(2 + idx_w + 1);
            let sub_trunc = truncate_to_width(&sub, sub_budget);
            let sub_w = Line::from(sub_trunc.as_str()).width();
            let sub_pad = w.saturating_sub(2 + idx_w + sub_w);
            let row1 = Line::from(vec![
                bar_span,
                Span::styled(" ".repeat(idx_w), bg_style),
                Span::styled(
                    sub_trunc,
                    bg_style.fg(if is_sel {
                        colors.text_secondary
                    } else {
                        colors.text_muted
                    }),
                ),
                Span::styled(" ".repeat(sub_pad), bg_style),
            ]);

            let mut lines = vec![Line::from(row0_spans), row1];
            if stride >= 3 {
                lines.push(Line::from(Span::styled(
                    "─".repeat(w),
                    Style::default().fg(div_fg),
                )));
            }
            ListItem::new(lines)
        })
        .collect();
    frame.render_widget(List::new(items), regions.main_list);

    if let Some(footer_area) = regions.list_footer {
        render_list_footer(
            frame,
            footer_area,
            &format!(
                "{} · 共 {} 首   [回车]播放排行  [[/]]切周榜/总榜  [r]刷新",
                app.ranking_tab.label(),
                entries.len()
            ),
            colors,
        );
    }
}

fn render_settings_view(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    if let Some(hdr) = regions.panel_header {
        let left = " 偏好设置";
        let right = "哔哩音乐 v1.0.0 ";
        let w = hdr.width as usize;
        let gap = w
            .saturating_sub(Line::from(left).width())
            .saturating_sub(Line::from(right).width());
        let line = Line::from(vec![
            Span::styled(
                left,
                Style::default()
                    .fg(colors.text)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" ".repeat(gap)),
            Span::styled(
                right,
                Style::default()
                    .fg(colors.accent_alt)
                    .add_modifier(Modifier::BOLD),
            ),
        ]);
        frame.render_widget(Paragraph::new(line), hdr);
    }

    let spacious = regions.main_list.height >= 16;
    let display_rows = build_settings_display_rows(spacious);
    let w = regions.main_list.width as usize;
    let div_fg = if colors.native_ansi {
        colors.border
    } else {
        lerp_color(colors.surface, colors.border, 0.45)
    };
    let mut cursor_pos: Option<(u16, u16)> = None;

    let items: Vec<ListItem<'_>> = display_rows
        .iter()
        .skip(regions.list_scroll_offset)
        .take(regions.main_list.height as usize)
        .enumerate()
        .map(|(visible_i, row)| match *row {
            SettingsDisplayRow::Section(sec_name) => {
                let prefix = format!(" ── {sec_name} ");
                let rem = w.saturating_sub(Line::from(prefix.as_str()).width());
                ListItem::new(Line::from(vec![
                    Span::styled(
                        prefix,
                        Style::default()
                            .fg(colors.accent)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("─".repeat(rem), Style::default().fg(colors.border)),
                ]))
            }
            SettingsDisplayRow::Divider => ListItem::new(Line::from(Span::styled(
                "─".repeat(w),
                Style::default().fg(div_fg),
            ))),
            SettingsDisplayRow::FieldDesc(idx) => {
                let field = SettingsField::ALL[idx];
                let is_sel = idx == app.settings_selected;
                let bg_style = if is_sel {
                    Style::default().bg(colors.active_bg)
                } else {
                    Style::default()
                };
                let bar = if is_sel {
                    Span::styled(
                        "▌ ",
                        bg_style.fg(colors.accent).add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::styled("  ", bg_style)
                };
                let desc_budget = w.saturating_sub(3);
                let desc_trunc = truncate_to_width(field.description(), desc_budget);
                let desc_w = Line::from(desc_trunc.as_str()).width();
                let pad = w.saturating_sub(2 + desc_w);
                ListItem::new(Line::from(vec![
                    bar,
                    Span::styled(
                        desc_trunc,
                        bg_style.fg(if is_sel {
                            colors.text_secondary
                        } else {
                            colors.text_muted
                        }),
                    ),
                    Span::styled(" ".repeat(pad), bg_style),
                ]))
                .style(bg_style)
            }
            SettingsDisplayRow::FieldTitle(idx) => {
                let field = SettingsField::ALL[idx];
                let is_sel = idx == app.settings_selected;
                let value = app.settings_value_label(field);
                let editing_this =
                    app.editing_terminal_cmd && field == SettingsField::TerminalCmd;
                let bg_style = if is_sel {
                    Style::default().bg(colors.active_bg)
                } else {
                    Style::default()
                };

                let line = if editing_this {
                    let prefix = format!("▌ {}：", field.label());
                    let before_cursor: String = app
                        .terminal_cmd_input
                        .chars()
                        .take(app.terminal_cmd_cursor)
                        .collect();
                    let x = regions.main_list.x
                        + (Line::from(prefix.as_str()).width()
                            + Line::from(before_cursor).width()) as u16;
                    let y = regions.main_list.y + visible_i as u16;
                    cursor_pos = Some((
                        x.min(regions.main_list.x + regions.main_list.width.saturating_sub(1)),
                        y,
                    ));
                    Line::from(vec![
                        Span::styled(prefix, bg_style.fg(colors.accent)),
                        Span::styled(value, bg_style.fg(colors.active_fg)),
                    ])
                } else {
                    let bar = if is_sel {
                        Span::styled(
                            "▌ ",
                            bg_style.fg(colors.accent).add_modifier(Modifier::BOLD),
                        )
                    } else {
                        Span::styled("  ", bg_style)
                    };
                    let val_badge = if is_sel {
                        if field == SettingsField::TerminalCmd {
                            format!(" {value}  [回车编辑] ")
                        } else {
                            format!(" ‹ {value} › ")
                        }
                    } else {
                        format!(" {value} ")
                    };
                    let val_w = Line::from(val_badge.as_str()).width();
                    let lbl_budget = w.saturating_sub(2 + val_w + 1);
                    let lbl = truncate_to_width(field.label(), lbl_budget);
                    let lbl_w = Line::from(lbl.as_str()).width();
                    let gap = w.saturating_sub(2 + lbl_w + val_w);
                    Line::from(vec![
                        bar,
                        Span::styled(
                            lbl,
                            if is_sel {
                                bg_style.fg(colors.active_fg).add_modifier(Modifier::BOLD)
                            } else {
                                bg_style.fg(colors.text)
                            },
                        ),
                        Span::styled(" ".repeat(gap), bg_style),
                        Span::styled(
                            val_badge,
                            bg_style
                                .fg(if is_sel {
                                    colors.accent
                                } else {
                                    colors.text_secondary
                                })
                                .add_modifier(if is_sel {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                    ])
                };
                ListItem::new(line).style(bg_style)
            }
        })
        .collect();

    frame.render_widget(List::new(items), regions.main_list);
    if let Some((cx, cy)) = cursor_pos {
        frame.set_cursor_position((cx, cy));
    }

    // Muted helper description for the currently selected setting
    if let Some(hint_area) = regions.settings_hint {
        if let Some(&field) = SettingsField::ALL.get(app.settings_selected) {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    truncate_to_width(
                        &format!(" 说明：{}", field.description()),
                        hint_area.width as usize,
                    ),
                    Style::default().fg(colors.text_muted),
                ))),
                hint_area,
            );
        }
    }

    // Wide layout: Live Theme Preview Card
    if let Some(preview_area) = regions.settings_preview {
        render_theme_preview_card(frame, preview_area, app, colors);
    }
}

fn render_theme_preview_card(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    colors: &ThemeColors,
) {
    if area.width < 22 || area.height < 8 {
        return;
    }
    let card_area = Rect::new(
        area.x + 1,
        area.y,
        area.width.saturating_sub(1),
        area.height,
    );
    let block = Block::default()
        .title(Span::styled(
            " 主题实时预览 ",
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border))
        .style(if colors.native_ansi {
            Style::default()
        } else {
            Style::default().bg(colors.surface)
        });
    let inner = block.inner(card_area);
    frame.render_widget(block, card_area);

    if inner.width < 12 || inner.height < 6 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(2),
            Constraint::Min(4),
            Constraint::Length(3),
        ])
        .split(inner);

    // Theme header
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                theme_label(app.active_palette()),
                Style::default()
                    .fg(colors.text)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  ·  {} {}", app.deck_style.icon(), app.deck_style.label()),
                Style::default().fg(colors.accent),
            ),
        ])),
        chunks[0],
    );

    // Color swatches
    let swatches = Line::from(vec![
        Span::styled("色板 ", Style::default().fg(colors.text_muted)),
        Span::styled("██", Style::default().fg(colors.accent)),
        Span::raw(" "),
        Span::styled("██", Style::default().fg(colors.accent_alt)),
        Span::raw(" "),
        Span::styled("██", Style::default().fg(colors.border_focused)),
        Span::raw(" "),
        Span::styled("██", Style::default().fg(colors.success)),
        Span::raw(" "),
        Span::styled("██", Style::default().fg(colors.warning)),
        Span::raw(" "),
        Span::styled("██", Style::default().fg(colors.error)),
    ]);
    frame.render_widget(Paragraph::new(swatches), chunks[1]);

    // Sample rounded active track card
    let sample_card = vec![
        Line::from(vec![
            Span::styled("▌ ♪ ", Style::default().fg(colors.accent).add_modifier(Modifier::BOLD)),
            Span::styled("夜に駆ける", Style::default().fg(colors.active_fg).add_modifier(Modifier::BOLD)),
            Span::styled("  YOASOBI", Style::default().fg(colors.text_secondary)),
        ]),
        Line::from(Span::styled(
            "  01:42 ━━━━━━━━●──────── -02:15",
            Style::default().fg(colors.accent),
        )),
    ];
    frame.render_widget(
        Paragraph::new(sample_card).style(Style::default().bg(colors.active_bg)),
        chunks[3],
    );

    // Live 16-bit Pixel Deck preview (in Kitty drawn via KittyOverlayManager RGBA32;
    // in non-Kitty terminals drawn with half-block sampling).
    if !app.kitty_graphics && chunks[4].width >= 8 && chunks[4].height >= 3 {
        let fit = fit_centered_rect(chunks[4], DECK_ASPECT_RATIO);
        render_pixel_deck_halfblock(
            app.deck_style,
            app.active_palette(),
            app.deck_step,
            true,
            fit,
            frame.buffer_mut(),
        );
    }

    // Sample faded/highlighted lyrics
    let lyric_sample = vec![
        Line::from(Span::styled(
            "上一句淡出歌词示例",
            Style::default().fg(colors.text_muted),
        )),
        Line::from(Span::styled(
            "♪ 当前高亮歌词示例",
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "下一句柔和过渡歌词",
            Style::default().fg(colors.text_secondary),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lyric_sample).alignment(Alignment::Center),
        chunks[5],
    );
}

fn play_mode_icon(mode: PlayMode) -> &'static str {
    match mode {
        PlayMode::Sequential => "→",
        PlayMode::LoopAll => "↻",
        PlayMode::LoopOne => "↻1",
        PlayMode::Shuffle => "⇄",
    }
}

/// Universal standard Unicode fallback icons for non-Kitty terminals (zero Nerd Font PUA dependency).
fn nav_fallback_icon(v: View) -> &'static str {
    match v {
        View::Discover => "⌂ ",
        View::Search => "⌕ ",
        View::Library => "♫ ",
        View::Settings => "⚙ ",
        View::Lyrics => "≡ ",
        View::Queue => "≡ ",
        View::Account => "● ",
        View::Pages => "◫ ",
    }
}

fn current_live_lyric(app: &App) -> Option<&str> {
    let doc = app.lyrics.as_ref().filter(|d| !d.lines.is_empty())?;
    let idx = active_lyric_index(&doc.lines, app.playback.position_ms, doc.offset_ms).unwrap_or(0);
    doc.lines
        .get(idx)
        .map(|l| l.text.trim())
        .filter(|s| !s.is_empty())
}

fn next_queue_track_title(app: &App) -> Option<&str> {
    let cur = app.current_index?;
    let next_idx = if cur + 1 < app.queue.len() {
        cur + 1
    } else if app.playback.play_mode == PlayMode::LoopAll && !app.queue.is_empty() {
        0
    } else {
        return None;
    };
    app.queue.get(next_idx).map(|t| t.title.as_str())
}

fn format_volume_bar(app: &App) -> String {
    if app.is_muted() {
        return "🔇 静音".to_string();
    }
    let pct = (app.playback.volume * 100.0).round() as u32;
    let filled = ((app.playback.volume * 6.0).round() as usize).min(6);
    let empty = 6 - filled;
    let icon = if pct >= 50 { "🔊" } else { "🔉" };
    format!(
        "{icon} {}{} {:>3}%",
        "▮".repeat(filled),
        "▯".repeat(empty),
        pct
    )
}

fn context_shortcut_footer(app: &App) -> &'static str {
    match app.view {
        View::Discover => {
            "[回车]播列表 [b]选中加歌单 [B]当前播加歌单 [N]新建歌单 [f]喜欢 [R]漫游 [?]帮助"
        }
        View::Search => {
            if app.search_focused {
                "[回车]提交搜索  [Esc]退出输入"
            } else if app.search_tab == SearchTab::Playlist {
                if app.search_active_collection.is_some() {
                    "[回车]从此处播整集 [A]从头播整集 [F]收藏合集 [b]选中加歌单 [Esc]返回合集"
                } else {
                    "[/]搜索 [回车]展开合集 [A]整集播放 [f/F]收藏合集 [s]顺序/循环/随机 [</>]翻页"
                }
            } else {
                "[/]搜索 [回车]播搜索列表 [b]选中加歌单 [B]当前播加歌单 [N]新建歌单 [f]喜欢 [?]帮助"
            }
        }
        View::Library => match app.library_tab {
            LibraryTab::Liked => {
                "[回车]播整单 [A]从头播 [b]加歌单 [f/d]取消喜欢 [N]新建歌单 [[/]]切分类 [?]帮助"
            }
            LibraryTab::Playlists => {
                if app.playlist_active.is_some() {
                    "[回车]播整单 [A]从头播 [M]移到其他歌单 [d]移出 [N]新建歌单 [Esc]返回"
                } else {
                    "[回车]打开歌单 [N]新建歌单 [E]重命名 [d]删除 [[/]]切分类 [?]帮助"
                }
            }
            LibraryTab::Favorites => {
                "[回车]打开/播整单 [i]转存歌单 [b]加歌单 [N]新建歌单 [</>]翻页 [[/]]切分类"
            }
            LibraryTab::History => {
                "[回车]播历史列表 [b]选中加歌单 [B]当前播加歌单 [f]喜欢 [N]新建歌单 [[/]]切分类"
            }
            LibraryTab::Collections => {
                if app.saved_collection_active.is_some() {
                    "[回车]从此处播整集 [A]从头播整集 [b]选中加歌单 [s]模式 [Esc]返回收藏合集"
                } else {
                    "[回车]展开合集 [A]整集播放 [d]取消收藏 [s]顺序/循环/随机 [[/]]切分类"
                }
            }
        },
        View::Queue => "[回车]播放 [d]移除 [J/K]排序 [C]清空 [s]模式 [l]歌词 [?]帮助",
        View::Lyrics => "[↑/↓]选句 [回车]跳转播放 [t]翻译 [[/]]偏移±200ms [o]播放列表 [c]主题 [?]帮助",
        View::Account => "[回车]播排行 [[/]]周榜/总榜 [a]换头像 [r]刷新 [u]扫码 [S]短信 [L]退出 [Esc]返回",
        View::Settings => "[j/k]选择 [←/→/回车]修改 [o]播放列表 [c]切主题 [?]帮助",
        View::Pages => "[回车]从此处播分集 [A]从头播全部分集 [r]刷新 [Esc]返回",
    }
}

fn render_prototype_footer(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &App,
    colors: &ThemeColors,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border))
        .style(if colors.native_ansi {
            Style::default()
        } else {
            Style::default().bg(colors.surface)
        });
    let inner = block.inner(regions.transport);
    frame.render_widget(block, regions.transport);

    if inner.height == 0 || inner.width < 12 {
        return;
    }
    let padded = if inner.width > 2 {
        Rect::new(inner.x + 1, inner.y, inner.width - 2, inner.height)
    } else {
        inner
    };

    // On non-Home pages (height >= 2), row 0 renders a slim clickable progress bar + transport status.
    if app.view != View::Discover && padded.height >= 2 {
        let pos = app.playback.position_ms;
        let dur = app.playback.duration_ms;
        let elapsed = format_ms(pos);
        let remain = if dur > 0 {
            format!("-{}", format_ms(dur.saturating_sub(pos)))
        } else {
            "-00:00".to_string()
        };
        if let Some(sb) = regions.seek_bar {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    elapsed,
                    Style::default().fg(colors.text_secondary),
                )),
                Rect::new(padded.x, padded.y, 5.min(padded.width), 1),
            );
            render_seek_bar(frame.buffer_mut(), sb, pos, dur, colors);
            let rx = sb.x + sb.width + 1;
            let mode_pill = format!(" {} ", play_mode_icon(app.playback.play_mode));
            let vol_prefix = if app.kitty_graphics {
                "   "
            } else if app.is_muted() {
                "✕  "
            } else {
                "◁  "
            };
            let vol_text = if app.is_muted() {
                format!("{vol_prefix}静音")
            } else {
                format!(
                    "{vol_prefix}{:>3}%",
                    (app.playback.volume * 100.0).round() as u32
                )
            };
            if rx < padded.x + padded.width {
                let q_style = if app.queue_modal_open {
                    Style::default()
                        .fg(colors.active_fg)
                        .bg(colors.active_bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(colors.text_secondary)
                };
                let q_label = if app.kitty_graphics { "    " } else { " ≡  " };
                let right_line = Line::from(vec![
                    Span::styled(remain, Style::default().fg(colors.text_muted)),
                    Span::raw("  "),
                    Span::styled(
                        mode_pill,
                        Style::default()
                            .fg(colors.accent)
                            .bg(colors.active_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw("  "),
                    Span::styled(
                        vol_text,
                        Style::default().fg(if app.is_muted() {
                            colors.warning
                        } else {
                            colors.accent
                        }),
                    ),
                    Span::raw("  "),
                    Span::styled(q_label, q_style),
                ]);
                frame.render_widget(
                    Paragraph::new(right_line),
                    Rect::new(rx, padded.y, (padded.x + padded.width).saturating_sub(rx), 1),
                );
            }
        }
    }

    // Bottom row: [key badges]  <gap>  [mini dancing EQ] Song Title
    let row_y = padded.y + padded.height - 1;
    let track_label = app
        .playback
        .current_track
        .as_ref()
        .map(|t| t.title.clone())
        .unwrap_or_else(|| "暂无播放曲目".into());

    let keys_hint = if app.view == View::Discover {
        "[空格]播放/暂停 [n/p]切歌 [o]播放列表 [/]搜索 [V]切唱机 [c]主题 [?]帮助"
    } else {
        context_shortcut_footer(app)
    };

    let total_w = padded.width as usize;
    let show_track = total_w >= 56;

    if show_track {
        let eq_spans = mini_eq_spans(app, colors);
        let eq_w = eq_spans.len() + 1; // 4 bars + trailing space
        let track_budget = (total_w / 2).clamp(18, 44);
        let track_trunc = truncate_to_width(&track_label, track_budget);
        let track_w = Line::from(track_trunc.as_str()).width();
        let right_w = eq_w + track_w;
        let keys_budget = total_w.saturating_sub(right_w + 2);
        let keys_trunc = truncate_to_width(keys_hint, keys_budget);
        let keys_w = Line::from(keys_trunc.as_str()).width();
        let gap = total_w.saturating_sub(keys_w + right_w);

        let mut spans = Vec::with_capacity(8);
        spans.push(Span::styled(
            keys_trunc,
            Style::default().fg(colors.text_muted),
        ));
        spans.push(Span::raw(" ".repeat(gap.max(1))));
        spans.extend(eq_spans);
        spans.push(Span::raw(" "));
        spans.push(Span::styled(track_trunc, Style::default().fg(colors.accent)));
        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(padded.x, row_y, padded.width, 1),
        );
    } else {
        frame.render_widget(
            Paragraph::new(Span::styled(
                truncate_to_width(keys_hint, total_w),
                Style::default().fg(colors.text_muted),
            )),
            Rect::new(padded.x, row_y, padded.width, 1),
        );
    }
}

/// 4-bar mini dancing equalizer right before the track title in the bottom-right footer.
/// Uses live FFT energy from `app.visualizer.bars` when playing (with a rhythmic fallback),
/// and flattens cleanly when paused.
fn mini_eq_spans(app: &App, colors: &ThemeColors) -> Vec<Span<'static>> {
    const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let playing = app.playback.status == PlaybackStatus::Playing;
    if !playing {
        return vec![
            Span::styled("▁", Style::default().fg(colors.text_muted)),
            Span::styled("▁", Style::default().fg(colors.text_muted)),
            Span::styled("▁", Style::default().fg(colors.text_muted)),
            Span::styled("▁", Style::default().fg(colors.text_muted)),
        ];
    }

    let bars = &app.visualizer.latest.bars;
    let has_fft = bars.iter().any(|&v| v > 4);
    let step = app.deck_step as usize;
    let bar_colors = [colors.vis_low, colors.vis_mid, colors.vis_high, colors.accent];
    let fallback_patterns: [[usize; 4]; 6] = [
        [2, 6, 4, 3],
        [4, 7, 5, 2],
        [5, 3, 7, 4],
        [3, 5, 6, 7],
        [6, 4, 3, 5],
        [2, 5, 7, 4],
    ];
    let pat = fallback_patterns[step % fallback_patterns.len()];

    (0..4)
        .map(|i| {
            let level = if has_fft && !bars.is_empty() {
                let idx = (i * bars.len()) / 4;
                let end = (((i + 1) * bars.len()) / 4).max(idx + 1).min(bars.len());
                let avg: f32 = bars[idx..end]
                    .iter()
                    .map(|&v| v as f32 / 255.0)
                    .sum::<f32>()
                    / (end - idx).max(1) as f32;
                ((avg.clamp(0.0, 1.0) * 7.0).round() as usize).clamp(1, 7)
            } else {
                pat[i]
            };
            Span::styled(
                LEVELS[level].to_string(),
                Style::default().fg(bar_colors[i]),
            )
        })
        .collect()
}

#[allow(dead_code)]
fn render_transport_bar_legacy(
    frame: &mut Frame<'_>,
    regions: &LayoutRegions,
    app: &mut App,
    colors: &ThemeColors,
) {
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(colors.border))
        .style(if colors.native_ansi {
            Style::default()
        } else {
            Style::default().bg(colors.surface)
        });
    let inner = block.inner(regions.transport);
    frame.render_widget(block, regions.transport);

    if inner.height == 0 || inner.width < 12 {
        return;
    }

    let padded = if inner.width > 2 {
        Rect::new(inner.x + 1, inner.y, inner.width - 2, inner.height)
    } else {
        inner
    };
    let content_h = padded.height.saturating_sub(1);

    // Optional mini cover art on far left
    if let Some(cover_rect) = regions.transport_cover {
        let cached = app
            .cover_path
            .clone()
            .and_then(|p| app.cover_art.get_or_load(Path::new(&p)).cloned());
        if let Some(c) = cached {
            render_cover_halfblock(c.image.as_ref(), cover_rect, frame.buffer_mut());
        } else {
            render_cover_placeholder(cover_rect, frame.buffer_mut(), colors);
        }
    }

    let right_w: u16 = if padded.width >= 110 {
        40
    } else if padded.width >= 76 {
        34
    } else if padded.width >= 60 {
        24
    } else {
        0
    };
    let left_w = if right_w > 0 {
        padded.width.saturating_sub(right_w + 2)
    } else {
        padded.width
    };
    let (text_x, text_w) = if regions.transport_cover.is_some() {
        (padded.x + 8, left_w.saturating_sub(8))
    } else {
        (padded.x, left_w)
    };

    // Left Row 0: Track title + artist + liked badge
    let row0_line = if let Some(track) = &app.playback.current_track {
        let mut spans = vec![Span::styled(
            truncate_to_width(&track.title, (text_w as usize).saturating_sub(14).max(8)),
            Style::default()
                .fg(colors.text)
                .add_modifier(Modifier::BOLD),
        )];
        let used = Line::from(spans.clone()).width();
        let rem = (text_w as usize).saturating_sub(used);
        if rem > 4 {
            let artist_part = format!(" — {}", track.artist.name);
            spans.push(Span::styled(
                truncate_to_width(&artist_part, rem.saturating_sub(2)),
                Style::default().fg(colors.text_secondary),
            ));
        }
        if app.liked_keys.contains(&track.id) {
            spans.push(Span::styled(" ♥", Style::default().fg(colors.accent)));
        }
        Line::from(spans)
    } else {
        let (badge, status_text) = app.playback_status_badge();
        Line::from(Span::styled(
            format!("{badge} {status_text} — 暂无播放曲目"),
            Style::default().fg(colors.text_muted),
        ))
    };
    frame.render_widget(
        Paragraph::new(row0_line),
        Rect::new(text_x, padded.y, text_w, 1),
    );

    // Left Row 1 (when content_h >= 3): Live single-line current lyric or status/next hint
    if content_h >= 3 {
        let lyric_line = if let Some(lyric) = current_live_lyric(app) {
            Line::from(vec![
                Span::styled("♪ ", Style::default().fg(colors.accent)),
                Span::styled(
                    truncate_to_width(lyric, text_w.saturating_sub(2) as usize),
                    Style::default().fg(colors.accent_alt),
                ),
            ])
        } else if let Some(next_title) = next_queue_track_title(app) {
            Line::from(Span::styled(
                truncate_to_width(&format!("下一首：{next_title}"), text_w as usize),
                Style::default().fg(colors.text_muted),
            ))
        } else {
            let (badge, status_text) = app.playback_status_badge();
            Line::from(Span::styled(
                format!("{badge} {status_text}"),
                Style::default().fg(colors.text_muted),
            ))
        };
        frame.render_widget(
            Paragraph::new(lyric_line),
            Rect::new(text_x, padded.y + 1, text_w, 1),
        );
    }

    // Seek bar row with timestamps
    if let Some(seek_rect) = regions.seek_bar {
        if text_w > 16 && seek_rect.x >= text_x + 6 {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    format_ms(app.playback.position_ms),
                    Style::default().fg(colors.text_muted),
                )),
                Rect::new(text_x, seek_rect.y, 5, 1),
            );
            frame.render_widget(
                Paragraph::new(Span::styled(
                    format_ms(app.playback.duration_ms),
                    Style::default().fg(colors.text_muted),
                ))
                .alignment(Alignment::Right),
                Rect::new(seek_rect.x + seek_rect.width + 1, seek_rect.y, 5, 1),
            );
        }
        render_seek_bar(
            frame.buffer_mut(),
            seek_rect,
            app.playback.position_ms,
            app.playback.duration_ms,
            colors,
        );
    }

    // Right side: play mode + ⏮ ⏸ ⏭ + volume bar + mini spectrum / next hint
    if right_w > 0 {
        let right_x = padded.x + left_w + 2;
        let play_icon = if app.playback.status == PlaybackStatus::Playing {
            "⏸"
        } else {
            "▶"
        };
        let mode_icon = play_mode_icon(app.playback.play_mode);
        let vol_str = format_volume_bar(app);

        let controls_line = if right_w >= 32 {
            Line::from(vec![
                Span::styled(mode_icon, Style::default().fg(colors.accent_alt)),
                Span::raw("  "),
                Span::styled("⏮ ", Style::default().fg(colors.text_secondary)),
                Span::styled(
                    format!("{play_icon} "),
                    Style::default()
                        .fg(colors.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled("⏭", Style::default().fg(colors.text_secondary)),
                Span::raw("  "),
                Span::styled(
                    vol_str,
                    Style::default().fg(if app.is_muted() {
                        colors.warning
                    } else {
                        colors.text_secondary
                    }),
                ),
            ])
        } else {
            Line::from(vec![
                Span::styled(mode_icon, Style::default().fg(colors.accent_alt)),
                Span::raw(" "),
                Span::styled("⏮ ", Style::default().fg(colors.text_secondary)),
                Span::styled(
                    format!("{play_icon} "),
                    Style::default()
                        .fg(colors.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled("⏭ ", Style::default().fg(colors.text_secondary)),
                Span::styled(
                    if app.is_muted() {
                        "🔇".to_string()
                    } else {
                        format!("{}%", (app.playback.volume * 100.0).round() as u32)
                    },
                    Style::default().fg(colors.text_muted),
                ),
            ])
        };
        frame.render_widget(
            Paragraph::new(controls_line).alignment(Alignment::Right),
            Rect::new(right_x, padded.y, right_w, 1),
        );

        // Next track hint beside mini visualizer when space permits
        if content_h >= 2 {
            let mini_w = regions.mini_visualizer.map(|r| r.width + 1).unwrap_or(0);
            let next_w = right_w.saturating_sub(mini_w);
            if next_w >= 12 {
                if let Some(next_title) = next_queue_track_title(app) {
                    frame.render_widget(
                        Paragraph::new(Line::from(Span::styled(
                            truncate_to_width(&format!("下一首：{next_title}"), next_w as usize),
                            Style::default().fg(colors.text_muted),
                        ))),
                        Rect::new(right_x, padded.y + 1, next_w, 1),
                    );
                }
            }
        }
    }

    if let Some(mini_rect) = regions.mini_visualizer {
        let mut mini_state = VisualizerState::new(VisualizerMode::SpectrumBars, app.active_palette());
        mini_state.latest = app.visualizer.latest.clone();
        mini_state.agc_peak = app.visualizer.agc_peak;
        render_visualizer(&mini_state, mini_rect, frame.buffer_mut());
    }

    // Bottom row: context-sensitive 1-line shortcut footer
    if padded.height >= 2 {
        let footer_y = padded.y + padded.height - 1;
        let hint = context_shortcut_footer(app);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_to_width(hint, padded.width as usize),
                Style::default().fg(colors.text_muted),
            ))),
            Rect::new(padded.x, footer_y, padded.width, 1),
        );
    }
}

fn render_seek_bar(
    buf: &mut ratatui::buffer::Buffer,
    area: Rect,
    pos_ms: u64,
    dur_ms: u64,
    colors: &ThemeColors,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let ratio = if dur_ms > 0 {
        (pos_ms as f64 / dur_ms as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let thumb = ((ratio * area.width.saturating_sub(1) as f64).round() as u16)
        .min(area.width.saturating_sub(1));
    for i in 0..area.width {
        let cell = &mut buf[(area.x + i, area.y)];
        if i < thumb {
            cell.set_char('━').set_fg(colors.accent);
        } else if i == thumb {
            cell.set_char('●').set_fg(colors.accent_alt);
        } else {
            cell.set_char('─').set_fg(colors.border);
        }
    }
}

fn render_qr_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    modal: &crate::app::QrModalState,
    colors: &ThemeColors,
) {
    let qr_lines = modal
        .info
        .as_ref()
        .and_then(|info| render_qr_halfblocks(&info.url).ok());
    let qr_w = qr_lines
        .as_ref()
        .and_then(|l| l.first())
        .map(|s| s.chars().count() as u16)
        .unwrap_or(32);
    let qr_h = qr_lines.as_ref().map(|l| l.len() as u16).unwrap_or(6);

    let footer_h: u16 = if modal.error.is_some() && qr_lines.is_some() {
        3
    } else {
        2
    };
    let box_w = (qr_w + 4).clamp(34, area.width);
    let required_h = qr_h + 2 + footer_h;
    let box_h = required_h.clamp(8, area.height);
    let popup = centered_rect(area, box_w, box_h);

    frame.render_widget(Clear, popup);
    let block = Block::default()
        .title(Span::styled(
            " 哔哩哔哩扫码登录 ",
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border_focused));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(footer_h)])
        .split(inner);

    if let Some(lines) = qr_lines {
        if chunks[0].height < qr_h {
            let msg = vec![
                Line::from("终端高度不足，无法完整显示二维码"),
                Line::from(format!("至少需要 {required_h} 行，请拉高窗口")),
            ];
            let pad = chunks[0].height.saturating_sub(2) / 2;
            let msg_rect = Rect::new(
                chunks[0].x,
                chunks[0].y + pad,
                chunks[0].width,
                chunks[0].height.saturating_sub(pad),
            );
            frame.render_widget(
                Paragraph::new(msg)
                    .alignment(Alignment::Center)
                    .wrap(Wrap { trim: true })
                    .style(Style::default().fg(colors.warning)),
                msg_rect,
            );
        } else {
            let pad = chunks[0].height.saturating_sub(qr_h) / 2;
            let qr_rect = Rect::new(chunks[0].x, chunks[0].y + pad, chunks[0].width, qr_h);
            let content: Vec<Line<'_>> = lines.into_iter().map(Line::from).collect();
            let qr_widget = Paragraph::new(content)
                .alignment(Alignment::Center)
                .style(Style::default().fg(Color::Black).bg(Color::White));
            frame.render_widget(qr_widget, qr_rect);
        }
    } else if modal.loading {
        frame.render_widget(
            Paragraph::new("正在获取二维码...").alignment(Alignment::Center),
            chunks[0],
        );
    } else {
        frame.render_widget(
            Paragraph::new("二维码暂不可用")
                .alignment(Alignment::Center)
                .style(Style::default().fg(colors.text_muted)),
            chunks[0],
        );
    }

    let status_line = if let Some(err) = &modal.error {
        Line::from(Span::styled(
            err.as_str(),
            Style::default()
                .fg(colors.error)
                .add_modifier(Modifier::BOLD),
        ))
    } else {
        let status_text = match modal.status {
            QrPollStatus::Waiting => "请使用哔哩哔哩手机端扫码",
            QrPollStatus::Scanned => "已扫码，请在手机上确认登录",
            QrPollStatus::Success => "登录成功！",
            QrPollStatus::Expired => "二维码已过期，按 r 刷新",
            QrPollStatus::Unknown => "状态未知，按 r 刷新",
        };
        Line::from(Span::styled(
            status_text,
            Style::default()
                .fg(if modal.status == QrPollStatus::Expired {
                    colors.warning
                } else {
                    colors.text
                })
                .add_modifier(Modifier::BOLD),
        ))
    };
    let status_lines = vec![
        status_line,
        Line::from(Span::styled(
            "[r] 刷新二维码  [s] 短信登录  [Esc] 取消",
            Style::default().fg(colors.text_muted),
        )),
    ];
    frame.render_widget(
        Paragraph::new(status_lines)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true }),
        chunks[1],
    );
}

fn render_sms_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    modal: &SmsModalState,
    colors: &ThemeColors,
) {
    let popup = centered_rect(area, 56.min(area.width), 12.min(area.height));
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .title(Span::styled(
            " 短信验证码登录 ",
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border_focused));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 4 || inner.width < 12 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(inner);

    let (header_text, input_title, input_text, cursor_idx, footer_text) = match modal.step {
        SmsStep::InputPhone => (
            format!("区号：+{}（默认中国大陆）", modal.country_cid),
            " 请输入手机号 ",
            modal.phone.as_str(),
            modal.phone_cursor,
            "[回车] 发送验证码（浏览器滑块验证）  [Esc] 取消",
        ),
        SmsStep::InputCode => (
            format!("已发送至 +{} {}", modal.country_cid, modal.phone),
            " 请输入 6 位短信验证码 ",
            modal.code.as_str(),
            modal.code_cursor,
            "[回车] 确认登录  [Esc] 取消",
        ),
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            header_text,
            Style::default().fg(colors.text),
        ))),
        chunks[0],
    );

    let input_block = Block::default()
        .title(Span::styled(
            input_title,
            Style::default().fg(colors.accent),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border_focused));
    let input_inner = input_block.inner(chunks[1]);
    frame.render_widget(input_block, chunks[1]);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            input_text,
            Style::default().fg(colors.text),
        ))),
        input_inner,
    );
    if !modal.submitting && input_inner.width > 0 && input_inner.height > 0 {
        let prefix: String = input_text.chars().take(cursor_idx).collect();
        let offset_w = Line::from(prefix).width() as u16;
        let cx = input_inner.x + offset_w.min(input_inner.width.saturating_sub(1));
        frame.set_cursor_position((cx, input_inner.y));
    }

    let msg_line = if let Some(err) = &modal.error {
        Line::from(Span::styled(err.as_str(), Style::default().fg(colors.error)))
    } else if let Some(status) = &modal.status_message {
        Line::from(Span::styled(
            status.as_str(),
            Style::default().fg(colors.accent_alt),
        ))
    } else {
        Line::from(Span::styled(
            "点击回车后将通过系统浏览器打开极验人机验证。",
            Style::default().fg(colors.text_muted),
        ))
    };
    frame.render_widget(
        Paragraph::new(msg_line).wrap(Wrap { trim: true }),
        chunks[2],
    );

    frame.render_widget(
        Paragraph::new(truncate_to_width(footer_text, chunks[3].width as usize))
            .alignment(Alignment::Center)
            .style(Style::default().fg(colors.text_muted)),
        chunks[3],
    );
}

fn render_new_playlist_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    modal: &NewPlaylistModalState,
    colors: &ThemeColors,
) {
    let popup = centered_rect(area, 50.min(area.width), 9.min(area.height));
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .title(Span::styled(
            " 新建歌单 ",
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border_focused));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 4 || inner.width < 12 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(inner);

    let input_block = Block::default()
        .title(Span::styled(" 歌单名称 ", Style::default().fg(colors.accent)))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border_focused));
    let input_inner = input_block.inner(chunks[0]);
    frame.render_widget(input_block, chunks[0]);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            modal.name.as_str(),
            Style::default().fg(colors.text),
        ))),
        input_inner,
    );
    if input_inner.width > 0 && input_inner.height > 0 {
        let prefix: String = modal.name.chars().take(modal.cursor).collect();
        let offset_w = Line::from(prefix).width() as u16;
        let cx = input_inner.x + offset_w.min(input_inner.width.saturating_sub(1));
        frame.set_cursor_position((cx, input_inner.y));
    }

    if let Some(err) = &modal.error {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                err.as_str(),
                Style::default().fg(colors.error),
            ))),
            chunks[1],
        );
    }

    frame.render_widget(
        Paragraph::new("[回车] 创建  [Esc] 取消")
            .alignment(Alignment::Center)
            .style(Style::default().fg(colors.text_muted)),
        chunks[2],
    );
}

fn render_rename_playlist_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    modal: &RenamePlaylistModalState,
    colors: &ThemeColors,
) {
    let popup = centered_rect(area, 50.min(area.width), 9.min(area.height));
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .title(Span::styled(
            " 重命名本地歌单 ",
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border_focused));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 4 || inner.width < 12 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(inner);

    let input_block = Block::default()
        .title(Span::styled(" 新歌单名称 ", Style::default().fg(colors.accent)))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border_focused));
    let input_inner = input_block.inner(chunks[0]);
    frame.render_widget(input_block, chunks[0]);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            modal.name.as_str(),
            Style::default().fg(colors.text),
        ))),
        input_inner,
    );
    if input_inner.width > 0 && input_inner.height > 0 {
        let prefix: String = modal.name.chars().take(modal.cursor).collect();
        let offset_w = Line::from(prefix).width() as u16;
        let cx = input_inner.x + offset_w.min(input_inner.width.saturating_sub(1));
        frame.set_cursor_position((cx, input_inner.y));
    }

    if let Some(err) = &modal.error {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                err.as_str(),
                Style::default().fg(colors.error),
            ))),
            chunks[1],
        );
    }

    frame.render_widget(
        Paragraph::new("[回车] 保存  [Esc] 取消")
            .alignment(Alignment::Center)
            .style(Style::default().fg(colors.text_muted)),
        chunks[2],
    );
}

fn render_add_to_playlist_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    modal: &AddToPlaylistModalState,
    app: &App,
    colors: &ThemeColors,
) {
    let targets = app.picker_playlists();
    let list_rows = (targets.len() as u16).clamp(3, 10);
    let popup = centered_rect(area, 54.min(area.width), (list_rows + 5).min(area.height));
    frame.render_widget(Clear, popup);
    let title = match modal.mode {
        PlaylistPickerMode::AddSelected => " 将选中歌曲加入本地歌单 ",
        PlaylistPickerMode::AddPlaying => " 将正在播放加入本地歌单 ",
        PlaylistPickerMode::MoveFrom(_) => " 移动歌曲到其他本地歌单 ",
    };
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border_focused));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 3 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(inner);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            truncate_to_width(
                &format!("曲目：{}", modal.track.title),
                chunks[0].width as usize,
            ),
            Style::default().fg(colors.accent_alt),
        ))),
        chunks[0],
    );

    let items: Vec<ListItem<'_>> = targets
        .iter()
        .enumerate()
        .map(|(idx, pl)| {
            let is_sel = idx == modal.selected;
            let bar = if is_sel {
                Span::styled("▌ ", Style::default().fg(colors.accent))
            } else {
                Span::raw("  ")
            };
            ListItem::new(Line::from(vec![
                bar,
                Span::styled(
                    pl.name.as_str(),
                    if is_sel {
                        Style::default()
                            .fg(colors.active_fg)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(colors.text)
                    },
                ),
                Span::styled(
                    format!(" ({} 首)", pl.track_count),
                    Style::default().fg(colors.text_muted),
                ),
            ]))
            .style(if is_sel {
                Style::default().bg(colors.active_bg)
            } else {
                Style::default()
            })
        })
        .collect();
    frame.render_widget(List::new(items), chunks[1]);

    frame.render_widget(
        Paragraph::new("[j/k] 选择  [回车] 添加  [Esc] 取消")
            .alignment(Alignment::Center)
            .style(Style::default().fg(colors.text_muted)),
        chunks[2],
    );
}

pub fn queue_modal_rect(area: Rect) -> Rect {
    let w = ((area.width as u32 * 64) / 100)
        .clamp(44, 84)
        .min(area.width.saturating_sub(2) as u32) as u16;
    let h = ((area.height as u32 * 72) / 100)
        .clamp(12, 32)
        .min(area.height.saturating_sub(2) as u32) as u16;
    centered_rect(area, w, h)
}

pub fn queue_modal_list_rect(popup: Rect) -> Rect {
    let inner = Block::default().borders(Borders::ALL).inner(popup);
    let padded = if inner.width > 2 {
        Rect::new(inner.x + 1, inner.y, inner.width - 2, inner.height)
    } else {
        inner
    };
    if padded.height >= 4 {
        // Reserve 1 top breathing/header row + 1 bottom shortcut footer row.
        Rect::new(
            padded.x,
            padded.y + 1,
            padded.width,
            padded.height.saturating_sub(2),
        )
    } else {
        padded
    }
}

fn render_queue_modal(frame: &mut Frame<'_>, area: Rect, app: &App, colors: &ThemeColors) {
    let popup = queue_modal_rect(area);
    let list_rect = queue_modal_list_rect(popup);
    frame.render_widget(Clear, popup);

    let surface_style = if colors.native_ansi {
        Style::default()
    } else {
        Style::default().bg(colors.surface)
    };
    let title = format!(" ≡ 播放列表 · 共 {} 首 ", app.queue.len());
    let mode_badge = format!(
        " {} {} · [Esc] 关闭 ",
        play_mode_icon(app.playback.play_mode),
        crate::app::play_mode_label(app.playback.play_mode)
    );
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .title_top(
            Line::from(Span::styled(
                mode_badge,
                Style::default().fg(colors.text_muted),
            ))
            .right_aligned(),
        )
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border_focused))
        .style(surface_style);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if list_rect.height == 0 || list_rect.width < 10 {
        return;
    }

    if app.queue.is_empty() {
        frame.render_widget(
            Paragraph::new(" 播放列表为空，可在首页、搜索或音乐库按回车播放曲目。")
                .style(Style::default().fg(colors.text_muted)),
            list_rect,
        );
    } else {
        let stride = if list_rect.height >= 6 { 3 } else { 1 };
        let vis_items = (list_rect.height as usize / stride).max(1);
        let sel = app.queue_selected.min(app.queue.len().saturating_sub(1));
        let scroll = if sel >= vis_items {
            sel + 1 - vis_items
        } else {
            0
        };
        render_track_table(
            frame,
            None,
            list_rect,
            scroll,
            &app.queue,
            Some(sel),
            app.current_index,
            app,
            colors,
        );
    }

    if inner.height >= 4 {
        let footer_y = inner.y + inner.height - 1;
        let footer_rect = Rect::new(list_rect.x, footer_y, list_rect.width, 1);
        let hint = "[回车]播放 [d]移除 [J/K]排序 [C]清空 [s]模式 [空格]播/停 [Esc/o]关闭";
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_to_width(hint, footer_rect.width as usize),
                Style::default().fg(colors.text_muted),
            )))
            .alignment(Alignment::Center),
            footer_rect,
        );
    }
}

fn help_section_line(title: &str, colors: &ThemeColors) -> Line<'static> {
    Line::from(Span::styled(
        format!(" {title}"),
        Style::default()
            .fg(colors.accent)
            .add_modifier(Modifier::BOLD),
    ))
}

fn help_entry_line(
    key: &str,
    desc: &str,
    key_col_w: usize,
    max_w: usize,
    colors: &ThemeColors,
) -> Line<'static> {
    let padded_key = format!(" {}", pad_to_width(key, key_col_w));
    let desc_max = max_w.saturating_sub(Line::from(padded_key.as_str()).width());
    Line::from(vec![
        Span::styled(
            padded_key,
            Style::default()
                .fg(colors.accent_alt)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            truncate_to_width(desc, desc_max),
            Style::default().fg(colors.text_secondary),
        ),
    ])
}

fn render_help_overlay(frame: &mut Frame<'_>, area: Rect, colors: &ThemeColors) {
    let two_col = area.width >= 78 && area.height >= 21;
    let popup_w = if two_col {
        84.min(area.width.saturating_sub(2))
    } else {
        64.min(area.width)
    };
    let popup_h = 22.min(area.height);
    let popup = centered_rect(area, popup_w, popup_h);

    frame.render_widget(Clear, popup);
    let block = Block::default()
        .title(Span::styled(
            " 快捷键与鼠标说明 ",
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(colors.border_focused))
        .style(if colors.native_ansi {
            Style::default()
        } else {
            Style::default().bg(colors.surface)
        });
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.height < 3 || inner.width < 20 {
        return;
    }

    let vchunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(inner);

    if two_col {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(vchunks[0]);

        let kw = 11usize;
        let lw = cols[0].width as usize;
        let rw = cols[1].width as usize;

        let left = vec![
            help_section_line("播放控制", colors),
            help_entry_line("空格", "播放 / 暂停", kw, lw, colors),
            help_entry_line("n / p", "下一首 / 上一首", kw, lw, colors),
            help_entry_line("← / →", "快退 / 快进 5 秒", kw, lw, colors),
            help_entry_line("+ / -", "音量增减 5%", kw, lw, colors),
            help_entry_line("m / s", "静音 / 切换播放模式", kw, lw, colors),
            Line::from(""),
            help_section_line("页面导航", colors),
            help_entry_line("1 - 4 / 5", "首页～设置 / 个人中心", kw, lw, colors),
            help_entry_line("l / o", "全屏歌词 / 弹出播放列表", kw, lw, colors),
            help_entry_line("Tab/S-Tab", "循环切换顶部页面", kw, lw, colors),
            help_entry_line("[ / ]", "切子页签（歌词页调偏移）", kw, lw, colors),
            help_entry_line("< / >", "列表上一页 / 下一页", kw, lw, colors),
            help_entry_line("/", "聚焦搜索输入框", kw, lw, colors),
            help_entry_line("q / Q", "隐入后台 / 退出服务", kw, lw, colors),
        ];

        let right = vec![
            help_section_line("列表与歌单", colors),
            help_entry_line("j/k ↑/↓", "上下移动选择", kw, rw, colors),
            help_entry_line("回车 / A", "播当前列表 / 从头播整集", kw, rw, colors),
            help_entry_line("f / F", "喜欢单曲 / 收藏合集", kw, rw, colors),
            help_entry_line("b / B", "选中加歌单 / 当前播加歌单", kw, rw, colors),
            help_entry_line("N / E / M", "新建歌单 / 重命名 / 移歌", kw, rw, colors),
            help_entry_line("P / R / i", "分集 / 漫游 / 转存收藏夹", kw, rw, colors),
            help_entry_line("d / J / K", "移除 / 队列下移与上移", kw, rw, colors),
            Line::from(""),
            help_section_line("歌词与外观", colors),
            help_entry_line("t", "歌词页切换双语翻译", kw, rw, colors),
            help_entry_line("v / V", "切换 6 款像素唱机", kw, rw, colors),
            help_entry_line("c", "循环切换 6 套主题配色", kw, rw, colors),
            Line::from(""),
            help_section_line("个人中心与账号", colors),
            help_entry_line("u / S / L", "扫码 / 短信登录 / 退出", kw, rw, colors),
            help_entry_line("a / 鼠标", "换像素头像 / 点击与滚轮", kw, rw, colors),
        ];

        frame.render_widget(Paragraph::new(left), cols[0]);
        frame.render_widget(Paragraph::new(right), cols[1]);
    } else {
        let kw = 13usize;
        let w = vchunks[0].width as usize;
        let lines = vec![
            help_section_line("播放控制", colors),
            help_entry_line("空格 / n / p", "播放暂停 / 下一首 / 上一首", kw, w, colors),
            help_entry_line("← / → / +/-", "快退快进 5 秒 / 音量 ±5%", kw, w, colors),
            help_entry_line("m / s", "静音 / 切换播放模式", kw, w, colors),
            help_section_line("页面导航", colors),
            help_entry_line("1 - 5 / l / o", "首页～个人中心 / 歌词 / 队列", kw, w, colors),
            help_entry_line("[ / ] / < / >", "切子页签（歌词偏移）/ 翻页", kw, w, colors),
            help_entry_line("/ / q / Q", "搜索 / 隐入后台 / 退出服务", kw, w, colors),
            help_section_line("列表与歌单", colors),
            help_entry_line("j/k / 回车", "移动选择 / 播放或打开", kw, w, colors),
            help_entry_line("a/A / f/b / P", "入队 / 喜欢加歌单 / 视频分集", kw, w, colors),
            help_entry_line("R/i/C / d/J/K", "漫游转存新建 / 移除与排序", kw, w, colors),
            help_section_line("歌词与外观", colors),
            help_entry_line("l / t / V / c", "歌词页 / 翻译 / 像素唱机 / 主题", kw, w, colors),
            help_section_line("账号", colors),
            help_entry_line("u / S / L", "扫码登录 / 账号页短信 / 退出登录", kw, w, colors),
        ];
        frame.render_widget(Paragraph::new(lines), vchunks[0]);
    }

    frame.render_widget(
        Paragraph::new(" 按 ? 或 Esc 关闭帮助 ")
            .alignment(Alignment::Center)
            .style(Style::default().fg(colors.text_muted)),
        vchunks[1],
    );
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

fn format_secs(secs: u64) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

fn format_ms(ms: u64) -> String {
    format_secs(ms / 1000)
}

fn pad_to_width(s: &str, target_width: usize) -> String {
    let w = Line::from(s).width();
    if w >= target_width {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(target_width - w))
    }
}

/// Single-line display helper that smoothly scrolls `s` like a marquee when its display width
/// exceeds `max_width`, or returns `s` untouched when it fits.
fn marquee_to_width(s: &str, max_width: usize, tick: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if Line::from(s).width() <= max_width {
        return s.to_string();
    }
    let loop_str = format!("{s}   ·   ");
    let chars: Vec<char> = loop_str.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    let start = tick % chars.len();
    let mut out = String::new();
    let mut width = 0usize;
    for i in 0..chars.len() {
        let ch = chars[(start + i) % chars.len()];
        let mut buf = [0u8; 4];
        let ch_w = Line::from(ch.encode_utf8(&mut buf) as &str).width();
        if width + ch_w > max_width {
            break;
        }
        out.push(ch);
        width += ch_w;
    }
    out
}

fn truncate_to_width(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut width = 0usize;
    for ch in s.chars() {
        let ch_w = Line::from(ch.to_string()).width();
        if width + ch_w > max_width {
            break;
        }
        out.push(ch);
        width += ch_w;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use bilimusic_core::models::VisualizerFrame;
    use bilimusic_core::config::AppConfig;
    use bilimusic_core::models::{Artist, LyricLine, LyricsDocument, Track, TrackId};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::visualizer::ALL_THEMES;

    fn sample_track(bvid: &str, cid: &str, title: &str, artist: &str, dur: u64) -> Track {
        Track {
            id: TrackId::new(bvid, cid),
            title: title.into(),
            artist: Artist {
                id: Some("1".into()),
                name: artist.into(),
            },
            duration_secs: dur,
            cover_url: String::new(),
            page_count: 1,
            part_title: None,
        }
    }

    #[test]
    fn tiny_terminal_renders_resize_prompt_without_panic() {
        let backend = TestBackend::new(30, 8);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = App::new(AppConfig::default());
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let content: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(content.contains("40"));
        assert!(content.contains("12"));
    }

    #[test]
    fn top_bar_and_three_column_home_adapt_to_width() {
        let app = App::new(AppConfig::default());
        let narrow = compute_layout(Rect::new(0, 0, 72, 24), &app);
        assert!(narrow.home_left.is_none());
        assert!(narrow.home_center.is_some());
        assert!(narrow.home_right.is_none());

        let medium = compute_layout(Rect::new(0, 0, 88, 24), &app);
        assert!(medium.home_left.is_some());
        assert!(medium.home_center.is_some());
        assert!(medium.home_right.is_none());

        let wide = compute_layout(Rect::new(0, 0, 120, 30), &app);
        assert!(wide.home_left.is_some());
        assert!(wide.home_center.is_some());
        assert!(wide.home_right.is_some());
        assert_eq!(wide.sidebar_items.len(), 4);
        assert_eq!(wide.nav_icon_slots.len(), 4);
        assert!(wide.account_pill.is_some());

        // Showing a toast must render inline inside top_bar without shifting main_panel.
        let mut with_toast = App::new(AppConfig::default());
        with_toast.set_toast("已加入我喜欢的：向阳而生", false);
        let wide_toast = compute_layout(Rect::new(0, 0, 140, 30), &with_toast);
        let wide_plain = compute_layout(Rect::new(0, 0, 140, 30), &app);
        assert_eq!(wide_toast.top_bar, wide_plain.top_bar);
        assert_eq!(wide_toast.main_panel, wide_plain.main_panel);
        let tr = wide_toast.toast.expect("toast rect should be placed inline");
        assert_eq!(tr.y, wide_toast.top_bar.y);
        assert!(tr.x + tr.width <= wide_toast.account_pill.unwrap().x);
    }

    #[test]
    fn top_bar_renders_six_prototype_tabs_and_account_pill() {
        let mut app = App::new(AppConfig::default());
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let buf = terminal.backend().buffer();
        let content: String = buf.content().iter().map(|c| c.symbol()).collect();
        let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact.contains("BILIMUSIC"));
        assert!(!compact.contains("BILIBILIMUSIC"));
        assert!(!compact.contains("哔哩音乐"));
        // Plan B dynamic pill: active tab (Discover) shows icon + label; inactive tabs show icon only.
        assert!(compact.contains("⌂首页"));
        assert!(compact.contains('⌕'));
        assert!(compact.contains('♫'));
        assert!(compact.contains('⚙'));
        assert!(!compact.contains("[4播放队列]"));
        assert!(!compact.contains("[4歌词]"));
        assert!(compact.contains("正在播放"));
        assert!(compact.contains("小电视"));
        assert!(compact.contains("16-BIT"));
        assert!(compact.contains("歌词"));
    }

    #[test]
    fn queue_modal_renders_popup_list_and_control_button() {
        let mut app = App::new(AppConfig::default());
        let t1 = sample_track("BV1q1", "1", "晴天", "周杰伦", 265);
        let t2 = sample_track("BV1q2", "2", "夜曲", "周杰伦", 226);
        app.queue = vec![t1.clone(), t2];
        app.current_index = Some(0);
        app.playback.current_track = Some(t1);

        let regions = compute_layout(Rect::new(0, 0, 120, 30), &app);
        assert!(regions.ctrl_queue.is_some(), "home should expose queue button hitbox");
        assert!(regions.queue_icon_slot.is_some(), "home should expose queue icon slot");

        app.queue_modal_open = true;
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let content: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact.contains("播放列表·共2首"));
        assert!(compact.contains("晴天"));
        assert!(compact.contains("夜曲"));
        assert!(compact.contains("[Esc/o]关闭"));
    }

    #[test]
    fn home_dashboard_renders_seek_bar_live_lyrics_and_controls_without_fast_forward() {
        let mut app = App::new(AppConfig::default());
        let track = sample_track("BV1bar", "1", "晴天", "周杰伦", 265);
        app.playback.current_track = Some(track);
        app.playback.status = PlaybackStatus::Playing;
        app.playback.duration_ms = 265_000;
        app.playback.position_ms = 62_000;
        app.lyrics = Some(LyricsDocument {
            source: "网易云音乐".into(),
            lines: vec![
                LyricLine {
                    time_ms: 10_000,
                    text: "故事的小黄花".into(),
                    translation: None,
                    words: Vec::new(),
                },
                LyricLine {
                    time_ms: 60_000,
                    text: "从出生那年就飘着".into(),
                    translation: None,
                    words: Vec::new(),
                },
            ],
            offset_ms: 0,
        });

        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let regions = compute_layout(Rect::new(0, 0, 120, 30), &app);
        let seek = regions.seek_bar.unwrap();
        let buf = terminal.backend().buffer();
        let row_text: String = (seek.x..seek.x + seek.width)
            .map(|x| buf[(x, seek.y)].symbol())
            .collect();
        assert!(row_text.contains('●'), "seek thumb missing: {row_text:?}");
        assert!(row_text.contains('━'), "seek fill missing: {row_text:?}");

        let all_text: String = buf.content().iter().map(|c| c.symbol()).collect();
        let compact: String = all_text.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact.contains("从出生那年就飘着"), "home lyric missing: {compact}");
        assert!(all_text.contains("◀◀"));
        assert!(all_text.contains("▶▶"));
        assert!(!all_text.contains('⏪'));
        assert!(!all_text.contains('⏩'));
        assert!(compact.contains("晴天"));
    }

    #[test]
    fn track_table_renders_aligned_columns_playing_marker_and_dimmed_tags() {
        let mut app = App::new(AppConfig::default());
        app.view = View::Queue;
        let t1 = sample_track("BV1a", "1", "【Hi-Res】夜曲 [4K]", "周杰伦", 226);
        let t2 = sample_track("BV1b", "2", "稻香", "周杰伦", 223);
        app.queue = vec![t1.clone(), t2];
        app.playback.current_track = Some(t1);

        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let buf = terminal.backend().buffer();
        let content: String = buf.content().iter().map(|c| c.symbol()).collect();
        let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact.contains("共2首"));
        assert!(compact.contains("时长"));
        assert!(compact.contains("夜曲"));
        assert!(compact.contains("周杰伦"));
        assert!(compact.contains("03:46"));
        assert!(compact.contains("02"));
        assert!(content.contains('♪'));
        assert!(content.contains('▌'));
        assert!(content.contains('─'));

        // Verify bracketed tag is rendered in muted color while main title uses accent.
        let colors = theme_colors(app.active_palette());
        let regions = compute_layout(Rect::new(0, 0, 100, 24), &app);
        let y0 = regions.main_list.y;
        let found_dim_tag = (regions.main_list.x..regions.main_list.x + regions.main_list.width)
            .any(|x| buf[(x, y0)].symbol() == "【" && buf[(x, y0)].fg == colors.text_secondary);
        let found_accent_title =
            (regions.main_list.x..regions.main_list.x + regions.main_list.width)
                .any(|x| buf[(x, y0)].symbol() == "夜" && buf[(x, y0)].fg == colors.accent);
        assert!(
            found_dim_tag,
            "bracketed tag on selected row should use text_secondary for legibility"
        );
        assert!(
            found_accent_title,
            "currently playing title should be highlighted in accent"
        );
    }

    #[test]
    fn search_empty_state_shows_recent_searches_and_hot_tracks() {
        let mut app = App::new(AppConfig::default());
        app.view = View::Search;
        app.recent_searches = vec!["周杰伦".into(), "初音未来".into()];
        app.toplist_tracks = vec![sample_track("BV1hot", "1", "热门曲目", "音乐UP", 190)];

        let backend = TestBackend::new(100, 26);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let content: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact.contains("最近搜索："));
        assert!(compact.contains("周杰伦"));
        assert!(compact.contains("热门推荐"));
        assert!(compact.contains("热门曲目"));
    }

    #[test]
    fn settings_wide_layout_renders_grouped_sections_and_live_theme_preview() {
        let mut app = App::new(AppConfig::default());
        app.view = View::Settings;
        let backend = TestBackend::new(140, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let content: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact.contains("外观"));
        assert!(compact.contains("播放"));
        assert!(compact.contains("歌词"));
        assert!(compact.contains("系统"));
        assert!(compact.contains("主题实时预览"));
        assert!(compact.contains("当前高亮歌词示例"));
        assert!(compact.contains("说明："));
    }

    #[test]
    fn help_modal_is_grouped_and_cjk_aligned_without_overflow_on_80x24() {
        let mut app = App::new(AppConfig::default());
        app.help_open = true;
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let buf = terminal.backend().buffer();
        let content: String = buf.content().iter().map(|c| c.symbol()).collect();
        let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        for section in ["播放控制", "页面导航", "列表与歌单", "歌词与外观", "个人中心与账号"] {
            assert!(compact.contains(section), "missing help section {section}");
        }
        assert!(compact.contains("n/p"));
        assert!(compact.contains("1-4"));
        assert!(compact.contains("个人中心"));
        assert!(compact.contains("播放列表"));
        assert!(compact.contains("新建歌单"));
        assert!(compact.contains("收藏合集"));
        assert!(content.contains('╭') && content.contains('╯'));
    }

    #[test]
    fn all_views_overlays_and_themes_render_without_panic() {
        let mut app = App::new(AppConfig::default());
        let mut track = sample_track("BV1test", "123", "中文测试标题", "UP主", 205);
        track.page_count = 2;
        app.search_results.push(track.clone());
        app.toplist_tracks.push(track.clone());
        app.queue = app.search_results.clone();
        app.current_index = Some(0);
        app.playback.current_track = Some(track);
        app.playback.duration_ms = 205_000;
        app.playback.position_ms = 60_000;
        app.connected = false;
        app.set_toast("Hello", false);

        for &theme in &ALL_THEMES {
            app.config.theme = theme;
            app.visualizer.set_palette(theme);
            for &view in &View::ALL {
                app.view = view;
                let backend = TestBackend::new(100, 30);
                let mut terminal = Terminal::new(backend).unwrap();
                terminal.draw(|f| render(f, &mut app)).unwrap();
            }
        }

        app.fullscreen_visualizer = true;
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        app.fullscreen_visualizer = false;
        app.help_open = true;
        terminal.draw(|f| render(f, &mut app)).unwrap();

        app.help_open = false;
        app.open_qr_modal();
        app.apply_qr_generated(
            app.qr_request_id,
            Ok(bilimusic_core::models::QrLoginInfo {
                url: "https://passport.bilibili.com/h5-app/passport/login/scan?navhide=1".into(),
                qrcode_key: "abc".into(),
            }),
        );
        terminal.draw(|f| render(f, &mut app)).unwrap();
    }

    #[test]
    fn qr_modal_displays_poll_error_while_qr_is_shown() {
        let mut app = App::new(AppConfig::default());
        app.open_qr_modal();
        let req_id = app.qr_request_id;
        app.apply_qr_generated(
            req_id,
            Ok(bilimusic_core::models::QrLoginInfo {
                url: "https://passport.bilibili.com/h5-app/passport/login/scan?navhide=1".into(),
                qrcode_key: "abc".into(),
            }),
        );
        app.apply_qr_poll(req_id, Err("network timeout".into()));

        let backend = TestBackend::new(80, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let content: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            content.contains("network timeout"),
            "QR poll error missing from rendered modal"
        );
        assert!(
            content.contains('▀') || content.contains('▄') || content.contains('█'),
            "QR matrix should remain visible alongside poll error"
        );
    }

    #[test]
    fn qr_modal_renders_full_unclipped_matrix_on_80x24() {
        let url = "https://passport.bilibili.com/h5-app/passport/login/scan?qrcode_key=0123456789abcdef0123456789abcdef";
        let qr_lines = render_qr_halfblocks(url).unwrap();
        assert_eq!(qr_lines.len(), 20);

        let mut app = App::new(AppConfig::default());
        app.open_qr_modal();
        let req_id = app.qr_request_id;
        app.apply_qr_generated(
            req_id,
            Ok(bilimusic_core::models::QrLoginInfo {
                url: url.into(),
                qrcode_key: "abc".into(),
            }),
        );

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let rendered_rows: Vec<String> = (0..24u16)
            .map(|y| {
                (0..80u16)
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect();
        assert!(
            rendered_rows.iter().any(|r| r.contains(&qr_lines[0])),
            "top QR finder row clipped on 80x24"
        );
        assert!(
            rendered_rows.iter().any(|r| r.contains(&qr_lines[18])),
            "bottom QR finder row clipped on 80x24"
        );
        assert!(
            rendered_rows
                .iter()
                .all(|r| !r.contains("终端高度不足"))
        );
    }

    #[test]
    fn qr_modal_shows_resize_prompt_when_terminal_too_short_for_matrix() {
        let url = "https://passport.bilibili.com/h5-app/passport/login/scan?qrcode_key=0123456789abcdef0123456789abcdef";
        let mut app = App::new(AppConfig::default());
        app.open_qr_modal();
        let req_id = app.qr_request_id;
        app.apply_qr_generated(
            req_id,
            Ok(bilimusic_core::models::QrLoginInfo {
                url: url.into(),
                qrcode_key: "abc".into(),
            }),
        );

        let backend = TestBackend::new(80, 16);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let content: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact.contains("终端高度不足"));
        assert!(compact.contains("24行"));
        assert!(!content.contains('█'));

        let long_url = "https://passport.bilibili.com/h5-app/passport/login/scan?navhide=1&qrcode_key=abcdefabcdefabcdefabcdefabcdefab&source=main_web";
        let long_qr_lines = render_qr_halfblocks(long_url).unwrap();
        let expected_rows = long_qr_lines.len() + 4;
        assert!(expected_rows > 24);
        app.apply_qr_generated(
            req_id,
            Ok(bilimusic_core::models::QrLoginInfo {
                url: long_url.into(),
                qrcode_key: "abc".into(),
            }),
        );
        let backend_24 = TestBackend::new(80, 24);
        let mut terminal_24 = Terminal::new(backend_24).unwrap();
        terminal_24.draw(|f| render(f, &mut app)).unwrap();

        let content_24: String = terminal_24
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        let compact_24: String = content_24.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact_24.contains("终端高度不足"));
        assert!(compact_24.contains(&format!("{expected_rows}行")));
        assert!(!content_24.contains('█'));
    }

    #[test]
    fn lyrics_view_renders_active_highlight_translation_and_offset_on_80x24() {
        let mut app = App::new(AppConfig::default());
        app.playback.current_track = Some(sample_track("BV1lyr", "1", "星月神话", "金莎", 240));
        app.playback.position_ms = 10_500;
        app.playback.duration_ms = 240_000;
        app.lyrics = Some(LyricsDocument {
            source: "网易云音乐".into(),
            lines: vec![
                LyricLine {
                    time_ms: 5_000,
                    text: "第一句歌词".into(),
                    translation: Some("First line".into()),
                    words: Vec::new(),
                },
                LyricLine {
                    time_ms: 10_000,
                    text: "高亮主歌词".into(),
                    translation: Some("对应中文翻译".into()),
                    words: Vec::new(),
                },
                LyricLine {
                    time_ms: 20_000,
                    text: "下一句歌词".into(),
                    translation: None,
                    words: Vec::new(),
                },
            ],
            offset_ms: 200,
        });
        app.visualizer.mode = VisualizerMode::SpectrumBars;
        app.visualizer.push_frame(VisualizerFrame {
            bars: vec![160; 32],
            peaks: vec![200; 32],
            waveform: vec![50, -50].into_iter().cycle().take(64).collect(),
        });
        app.lyrics_view_open = true;

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let buf = terminal.backend().buffer();
        let content: String = buf.content().iter().map(|c| c.symbol()).collect();
        let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact.contains("星月神话"));
        assert!(compact.contains("网易云音乐"));
        assert!(compact.contains("+200ms"));
        assert!(compact.contains("高亮主歌词"));
        assert!(compact.contains("对应中文翻译"));
        assert!(!compact.contains("频谱：柱状频谱"));
        assert!(content.contains('█') || content.contains('▇') || content.contains('▆'));

        let colors = theme_colors(app.active_palette());
        let found_highlighted = (0..24u16).any(|y| {
            let row_text: String = (0..80u16)
                .map(|x| buf[(x, y)].symbol())
                .filter(|s| !s.trim().is_empty())
                .collect();
            if row_text.contains("高亮主歌词") {
                (0..80u16).any(|x| {
                    let cell = &buf[(x, y)];
                    cell.symbol() == "高"
                        && (cell.fg == colors.accent || cell.fg == colors.peak)
                        && cell.modifier.contains(Modifier::BOLD)
                })
            } else {
                false
            }
        });
        assert!(
            found_highlighted,
            "active lyric line should use bold accent style"
        );
    }

    #[test]
    fn lyrics_view_wide_layout_renders_cover_card_and_faded_lyrics() {
        let mut app = App::new(AppConfig::default());
        app.playback.current_track = Some(sample_track("BV1wide", "1", "七里香", "周杰伦", 299));
        app.playback.position_ms = 21_000;
        app.playback.duration_ms = 299_000;
        app.lyrics = Some(LyricsDocument {
            source: "网易云音乐".into(),
            lines: vec![
                LyricLine {
                    time_ms: 5_000,
                    text: "远景第一句".into(),
                    translation: None,
                    words: Vec::new(),
                },
                LyricLine {
                    time_ms: 10_000,
                    text: "次近第二句".into(),
                    translation: None,
                    words: Vec::new(),
                },
                LyricLine {
                    time_ms: 15_000,
                    text: "相邻前一句".into(),
                    translation: None,
                    words: Vec::new(),
                },
                LyricLine {
                    time_ms: 20_000,
                    text: "当前高亮句".into(),
                    translation: None,
                    words: Vec::new(),
                },
                LyricLine {
                    time_ms: 25_000,
                    text: "相邻后一句".into(),
                    translation: None,
                    words: Vec::new(),
                },
            ],
            offset_ms: 0,
        });
        app.visualizer.push_frame(VisualizerFrame {
            bars: vec![150; 32],
            peaks: vec![200; 32],
            waveform: vec![40, -40].into_iter().cycle().take(64).collect(),
        });
        app.lyrics_view_open = true;

        let backend = TestBackend::new(140, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let buf = terminal.backend().buffer();
        let content: String = buf.content().iter().map(|c| c.symbol()).collect();
        let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact.contains("七里香"));
        assert!(compact.contains("周杰伦"));
        assert!(compact.contains("♪当前高亮句"));
        assert!(compact.contains("相邻前一句"));
        assert!(content.contains('╭') && content.contains('♪'));
    }

    #[test]
    fn karaoke_active_spans_sweeps_sung_lead_and_unsung_colors() {
        let colors = theme_colors(bilimusic_core::models::ThemePreset::CyberNeon);
        let spans = karaoke_active_spans("▌ ", "夜に駆ける", 40, 3, colors.accent, &colors);
        // Expected: prefix "▌ ", sung "夜に", lead "駆", unsung "ける"
        assert_eq!(spans.len(), 4);
        assert_eq!(spans[0].content.as_ref(), "▌ ");
        assert_eq!(spans[1].content.as_ref(), "夜に");
        assert_eq!(spans[1].style.fg, Some(colors.accent));
        assert_eq!(spans[2].content.as_ref(), "駆");
        assert_eq!(spans[2].style.fg, Some(colors.peak));
        assert_eq!(spans[3].content.as_ref(), "ける");
        assert_ne!(spans[3].style.fg, Some(colors.accent));
        assert_ne!(spans[3].style.fg, Some(colors.peak));
    }

    #[test]
    fn lyrics_view_renders_empty_fallback_and_hides_translation_when_disabled() {
        let mut app = App::new(AppConfig::default());
        app.playback.current_track = Some(sample_track("BV1empty", "1", "无歌词曲目", "未知歌手", 100));
        app.lyrics = None;
        app.lyrics_view_open = true;

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let content: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact.contains("无歌词曲目"));
        assert!(compact.contains("暂无歌词"));

        // When translation toggle is off, translation lines must not appear.
        app.config.show_lyric_translation = false;
        app.lyrics = Some(LyricsDocument {
            source: "B站字幕".into(),
            lines: vec![LyricLine {
                time_ms: 0,
                text: "Original line".into(),
                translation: Some("应该隐藏的翻译".into()),
                words: Vec::new(),
            }],
            offset_ms: 0,
        });
        terminal.draw(|f| render(f, &mut app)).unwrap();

        let content2: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        let compact2: String = content2.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact2.contains("Original"));
        assert!(!compact2.contains("应该隐藏的翻译"));
    }
}
