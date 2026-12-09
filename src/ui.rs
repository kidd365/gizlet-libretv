use crate::api::{self, Episode, Film};
use crate::catalog::Category;
use crate::cloud::{self, Provider};
use crate::input::{Editor, Purpose};
use crate::playback;
use crate::{app_name, App, Msg, Notice, QrPhase, Route, Tab};
use rayui::ffi::Color;
use rayui::images::{Key as ImageKey, ALL_CORNERS, TOP_CORNERS};
use rayui::keyboard::Key;
use rayui::prelude::*;
use rayui::theme::{mix as blend_color, rgba, Shape, TextStyle, TypeScale};

pub(super) const CANDIDATES: usize = 8;
pub(super) const RESULT_ROWS: usize = 12;
pub(super) const EPISODE_ROWS: usize = 16;
const SCROLL_TILE_PAD: f32 = 14.0;
const SCROLL_CONTROL_PAD: f32 = 12.0;
const POSTER_CARD_HEIGHT: f32 = 344.0;
const POSTER_ART_HEIGHT: f32 = 282.0;
const CLOUD_CARD_HEIGHT: f32 = 222.0;
const CLOUD_ART_HEIGHT: f32 = 162.0;

pub(super) fn app_theme() -> Theme {
    let mut theme = Theme::with_colors(ColorScheme {
        dark: true,
        background_top: rgb(0x16141B),
        background_bottom: rgb(0x0C0B0F),
        surface: rgb(0x201D26),
        surface_variant: rgb(0x2C2834),
        outline: rgb(0x3C3747),
        on_surface: rgb(0xF6F3EE),
        on_surface_variant: rgb(0xACA5B8),
        faint: rgb(0x6E687A),
        primary: rgb(0xFF9F7C),
        primary_bright: rgb(0xFFD5C4),
        on_primary: rgb(0x180F0C),
        error: rgb(0xFF6B6B),
        success: rgb(0x4ADE9B),
        warning: rgb(0xFFB54D),
        shadow: rgba(0x000000, 170),
        scrim: rgba(0x060509, 190),
    });
    theme.typography = TypeScale {
        display: TextStyle::new(48.0, Weight::Display),
        headline: TextStyle::new(30.0, Weight::Display),
        title: TextStyle::new(24.0, Weight::Display),
        body: TextStyle::new(22.0, Weight::Regular),
        body_strong: TextStyle::new(22.0, Weight::Bold),
        label: TextStyle::new(21.0, Weight::Bold),
        caption: TextStyle::new(18.0, Weight::Regular),
    };
    theme.shape = Shape {
        small: 8.0,
        medium: 12.0,
        large: 16.0,
        extra_large: 24.0,
    };
    theme.density = Density {
        kind: DensityKind::Compact,
        margin: 28.0,
        gap: 12.0,
        padding: 16.0,
        row_height: 58.0,
        control_height: 46.0,
        min_target: 44.0,
        top_bar: 64.0,
        bottom_bar: 54.0,
    };
    theme
}

pub(super) fn view(app: &App) -> Element<Msg> {
    if let Some(editor) = app.editor.as_ref() {
        return edit(app, editor);
    }
    let english = app.english;
    if app.route == Route::Playback {
        return player(app);
    }
    if app.route == Route::Home {
        let labels = if english {
            vec![
                "Discover".into(),
                "Favorites".into(),
                "Baidu".into(),
                "Quark".into(),
                "Recent".into(),
                "Settings".into(),
            ]
        } else {
            vec![
                "发现".into(),
                "收藏夹".into(),
                "百度网盘".into(),
                "夸克网盘".into(),
                "最近".into(),
                "设置".into(),
            ]
        };
        let body = match app.tab {
            Tab::Discover => discover(app),
            Tab::Favorites => favorites_tab(app),
            Tab::Baidu => cloud_tab(app, Provider::Baidu),
            Tab::Quark => cloud_tab(app, Provider::Quark),
            Tab::Recent => recent_tab(app),
            Tab::Settings => settings_tab(app),
        };
        let back_hint = match app.tab {
            Tab::Baidu if app.cloud_pane(Provider::Baidu).can_go_up() => {
                Some(tr(english, "返回上级", "Up"))
            }
            Tab::Quark if app.cloud_pane(Provider::Quark).can_go_up() => {
                Some(tr(english, "返回上级", "Up"))
            }
            Tab::Discover => None,
            _ => Some(tr(english, "回发现", "Discover")),
        };
        let home_ready = match app.tab {
            Tab::Discover => app.active_home_source().map_or_else(
                || !app.current_posters().is_empty(),
                |source| app.vod_home_ready(source.key),
            ),
            Tab::Baidu => !app.cloud_pane(Provider::Baidu).items.is_empty(),
            Tab::Quark => !app.cloud_pane(Provider::Quark).items.is_empty(),
            Tab::Favorites => !app.favorites.is_empty(),
            Tab::Recent | Tab::Settings => true,
        };
        let mut home = page(app_name(english))
            .brand()
            .key(("home", app.tab.index(), home_ready))
            .tabs(labels, app.tab.index(), |index| {
                Msg::Tab(Tab::from_index(index))
            })
            .body(body)
            .overlay(toast_overlay(app));
        if app.tab == Tab::Discover && app.home_source_picker_open {
            if let Some(picker) = home_source_picker(app) {
                home = home.overlay(Some(picker));
            }
        }
        if let Some(hint) = back_hint {
            home = home.on_back_hint(Msg::Back, hint);
        }
        return home.into();
    }

    let (title, body) = match app.route {
        Route::PosterDetail => (tr(english, "影片详情", "Title Details"), poster_detail(app)),
        Route::QrLogin => {
            let title = match app.qr_state.as_ref().map(|state| state.provider) {
                Some(Provider::Baidu) => tr(english, "扫码登录百度网盘", "Baidu QR Sign-In"),
                Some(Provider::Quark) => tr(english, "扫码登录夸克网盘", "Quark QR Sign-In"),
                None => tr(english, "扫码登录", "QR Sign-In"),
            };
            (title, qr_login(app))
        }
        Route::Companion => (tr(english, "手机扫码配置", "Phone Setup"), companion(app)),
        Route::Results => (tr(english, "搜索结果", "Search Results"), results(app)),
        Route::Details => (tr(english, "选集播放", "Episodes"), details(app)),
        Route::Home | Route::Playback => unreachable!(),
    };
    page(title)
        .key(app.route)
        .body(body)
        .overlay(toast_overlay(app))
        .on_back_hint(Msg::Back, tr(english, "返回", "Back"))
        .into()
}

fn toast_overlay(app: &App) -> Option<Element<Msg>> {
    app.toast
        .as_ref()
        .map(|(id, message, _)| toast(message.clone(), ("toast", *id)))
}

fn smart_fit_for(dims: Option<(u32, u32)>, box_portrait: bool) -> Fit {
    let Some((iw, ih)) = dims else {
        return Fit::Contain;
    };
    if iw == 0 || ih == 0 {
        return Fit::Contain;
    }
    if box_portrait {
        if iw * 100 <= ih * 108 {
            Fit::Cover
        } else {
            Fit::Contain
        }
    } else if iw * 100 >= ih * 105 {
        Fit::Cover
    } else {
        Fit::Contain
    }
}

fn smart_poster_box(
    cached: Option<(&std::path::Path, u32, u32)>,
    fallback_title: &str,
    accent: Color,
    width: f32,
    height: f32,
    radius: f32,
) -> Element<Msg> {
    let src = cached.map(|(path, _, _)| ImageSource::File(path.to_path_buf()));
    let dims = cached.map(|(_, w, h)| (w, h));
    let fit = smart_fit_for(dims, height >= width);
    let initials = poster_monogram(fallback_title);
    let label = short(fallback_title, 10);
    custom(move |painter, rect, _| {
        let matte = blend_color(accent, rgb(0x131118), 0.78);
        painter.shadow(rect.x, rect.y, rect.w, rect.h, radius, 8.0, 0.55);
        painter.rect(rect.x, rect.y, rect.w, rect.h, radius, matte);
        let tex = src.as_ref().and_then(|source| {
            let px = painter.scale * painter.dpi;
            let key = ImageKey::new(source, rect.w, rect.h, px, radius, ALL_CORNERS, fit);
            painter.images.get(&key)
        });
        if let Some(tex) = tex {
            painter.texture(tex, rect.x, rect.y, rect.w, rect.h, rgb(0xffffff));
        } else {
            painter.circle_gradient(
                rect.x + rect.w * 0.75,
                rect.y + rect.h * 0.22,
                rect.h * 0.65,
                alpha(accent, 0.28),
                alpha(accent, 0.0),
            );
            painter.text_center(
                &initials,
                rect.cx(),
                rect.cy() - 12.0,
                42.0,
                Weight::Display,
                alpha(rgb(0xF6F3EE), 0.72),
            );
            let st = painter.theme.text(Type::Caption);
            let fitted = painter.fit(&label, rect.w - 24.0, st.size, st.weight);
            painter.text_center(
                &fitted,
                rect.cx(),
                rect.cy() + 26.0,
                st.size,
                Weight::Bold,
                alpha(rgb(0xACA5B8), 0.9),
            );
        }
        painter.outline(rect.x, rect.y, rect.w, rect.h, radius, 1.0, rgba(0xFFFFFF, 26));
    })
    .width(Size::Fixed(width))
    .height(Size::Fixed(height))
}

#[allow(clippy::too_many_arguments)]
fn poster_card(
    title: String,
    subtitle: String,
    badge: Option<String>,
    accent: Color,
    cached: Option<(&std::path::Path, u32, u32)>,
    art_height: f32,
    total_height: f32,
    is_folder: bool,
) -> Element<Msg> {
    let src = cached.map(|(path, _, _)| ImageSource::File(path.to_path_buf()));
    let dims = cached.map(|(_, w, h)| (w, h));
    let fit = smart_fit_for(dims, art_height >= 200.0);
    let monogram = poster_monogram(&title);
    let card_el = custom(move |painter, rect, states| {
        let c = painter.colors();
        let radius = painter.theme.shape.medium;
        let footer_h = (rect.h - art_height).max(46.0);
        let art_h = (rect.h - footer_h).max(40.0);

        let art_tex = src.as_ref().and_then(|source| {
            let px = painter.scale * painter.dpi;
            let key = ImageKey::new(source, rect.w, art_h, px, radius, TOP_CORNERS, fit);
            painter.images.get(&key)
        });

        let grow = states.pop * 3.0 + if states.focused { 3.0 } else { 0.0 };
        let r = rect.grow(grow);
        let cur_art_h = (r.h - footer_h).max(40.0);

        if states.focused {
            painter.focus_ring(r.x, r.y, r.w, r.h, radius, states.pop);
        }

        let footer_fill = if states.hovered || states.focused {
            c.surface_variant
        } else {
            c.surface
        };
        painter.shadow(
            r.x,
            r.y,
            r.w,
            r.h,
            radius,
            if states.focused { 10.0 } else { 5.0 },
            if states.focused { 0.72 } else { 0.45 },
        );
        painter.rect(r.x, r.y, r.w, r.h, radius, footer_fill);

        let matte = blend_color(accent, rgb(0x121017), 0.76);
        if let Some(tex) = art_tex {
            // Paint a dark cinema matte behind Contain images so letterbox areas blend seamlessly.
            painter.rect(r.x, r.y, r.w, cur_art_h, radius, matte);
            painter.rect(r.x, r.y + cur_art_h - radius, r.w, radius, 0.0, matte);
            painter.texture(tex, r.x, r.y, r.w, cur_art_h, rgb(0xffffff));
        } else {
            let bg = if is_folder {
                blend_color(accent, rgb(0x1B1824), 0.55)
            } else {
                matte
            };
            painter.rect(r.x, r.y, r.w, cur_art_h, radius, bg);
            painter.rect(r.x, r.y + cur_art_h - radius, r.w, radius, 0.0, bg);
            painter.circle_gradient(
                r.x + r.w * 0.78,
                r.y + cur_art_h * 0.22,
                cur_art_h * 0.72,
                alpha(accent, 0.34),
                alpha(accent, 0.0),
            );
            if is_folder {
                let fw = 52.0;
                let fh = 38.0;
                let fx = r.cx() - fw / 2.0;
                let fy = r.y + cur_art_h / 2.0 - fh / 2.0 + 4.0;
                painter.rect(fx, fy - 7.0, 22.0, 12.0, 4.0, alpha(rgb(0xF6F3EE), 0.78));
                painter.rect(fx, fy, fw, fh, 7.0, alpha(rgb(0xF6F3EE), 0.90));
                painter.rect(
                    fx + 4.0,
                    fy + 6.0,
                    fw - 8.0,
                    fh - 10.0,
                    5.0,
                    alpha(accent, 0.55),
                );
            } else {
                painter.text_center(
                    &monogram,
                    r.cx(),
                    r.y + cur_art_h * 0.48,
                    36.0,
                    Weight::Display,
                    alpha(rgb(0xF6F3EE), 0.78),
                );
            }
        }

        if let Some(badge_text) = badge.as_deref().filter(|text| !text.is_empty()) {
            let cap_size = 15.5;
            let tw = painter.measure(badge_text, cap_size, Weight::Bold);
            let bw = (tw + 14.0).min(r.w - 16.0);
            let bh = 24.0;
            let bx = r.right() - bw - 8.0;
            let by = r.y + 8.0;
            painter.rect(bx, by, bw, bh, bh / 2.0, rgba(0x0B0A0F, 208));
            painter.outline(bx, by, bw, bh, bh / 2.0, 1.0, rgba(0xFFFFFF, 34));
            let text_color = if badge_text.starts_with('★') {
                c.warning
            } else {
                c.on_surface
            };
            let fitted = painter.fit(badge_text, bw - 10.0, cap_size, Weight::Bold);
            painter.text_center(&fitted, bx + bw / 2.0, by + bh / 2.0, cap_size, Weight::Bold, text_color);
        }

        // Subtle separator between artwork and footer + hairline card border.
        painter.rect(
            r.x,
            r.y + cur_art_h,
            r.w,
            1.0,
            0.0,
            rgba(0xFFFFFF, if states.focused { 36 } else { 18 }),
        );
        painter.outline(
            r.x,
            r.y,
            r.w,
            r.h,
            radius,
            1.0,
            if states.focused {
                alpha(c.primary, 0.85)
            } else {
                rgba(0xFFFFFF, 20)
            },
        );

        let pad = 10.0;
        let fy = r.y + cur_art_h;
        let title_size = 19.5;
        let sub_size = 15.5;
        let title_color = if states.focused {
            rgb(0xFFFFFF)
        } else {
            c.on_surface
        };
        let fitted_title = painter.fit(&title, r.w - pad * 2.0, title_size, Weight::Bold);
        let has_sub = !subtitle.is_empty();
        let title_cy = if has_sub {
            fy + footer_h * 0.36
        } else {
            fy + footer_h * 0.50
        };
        painter.text_mid(&fitted_title, r.x + pad, title_cy, title_size, Weight::Bold, title_color);
        if has_sub {
            let fitted_sub = painter.fit(&subtitle, r.w - pad * 2.0, sub_size, Weight::Regular);
            painter.text_mid(
                &fitted_sub,
                r.x + pad,
                fy + footer_h * 0.72,
                sub_size,
                Weight::Regular,
                c.on_surface_variant,
            );
        }

        if states.focused {
            painter.rect(
                r.x + 14.0,
                r.bottom() - 3.5,
                (r.w - 28.0).max(12.0),
                3.0,
                1.5,
                c.primary,
            );
        }
    });

    card_el
        .height(Size::Fixed(total_height))
        .fill_width()
        .focusable()
}

fn poster_monogram(title: &str) -> String {
    let ch = title
        .trim()
        .chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('影');
    ch.to_uppercase().collect()
}

fn home_source_picker(app: &App) -> Option<Element<Msg>> {
    let sources = app.direct_home_sources();
    if sources.is_empty() {
        return None;
    }
    let selected = app
        .active_home_source()
        .and_then(|active| sources.iter().position(|source| source.key == active.key))
        .unwrap_or(0);
    let labels = sources.iter().map(|source| short(&source.name, 26)).collect();
    let keys: Vec<_> = sources.into_iter().map(|source| source.key).collect();
    Some(
        picker(
            tr(app.english, "选择首页片源", "Choose a home source"),
            labels,
            selected,
            move |index| Msg::SelectHomeSource(keys[index].clone()),
        )
        .on_back(Msg::CloseHomeSources)
        .into(),
    )
}

fn compact_chip(
    label: String,
    selected: bool,
    autofocus: bool,
    search_hint: &'static str,
    on_press: Msg,
) -> Element<Msg> {
    let el = chip(label, selected)
        .height(Size::Fixed(38.0))
        .on_press(on_press)
        .on_secondary(Msg::Edit(Purpose::Search), search_hint);
    if autofocus {
        el.autofocus()
    } else {
        el
    }
}

fn discover(app: &App) -> Element<Msg> {
    let english = app.english;
    let search_hint = tr(english, "搜片", "Search");
    let active_source = app.active_home_source();
    let groups = active_source
        .as_ref()
        .map(|source| app.vod_groups(&source.key))
        .unwrap_or_default();
    let group_id = active_source
        .as_ref()
        .and_then(|source| app.current_vod_group(&source.key));
    let has_subcategories = active_source.as_ref().is_some_and(|source| {
        group_id.is_some_and(|gid| !app.vod_children(&source.key, gid).is_empty())
    });

    let categories: Vec<_> = if let Some(source) = active_source.as_ref() {
        std::iter::once(
            compact_chip(
                tr(english, "全部", "All").to_owned(),
                app.vod_selected_category.is_none(),
                app.vod_selected_category.is_none()
                    && app.category_focus.is_some()
                    && has_subcategories,
                search_hint,
                Msg::SelectVodCategory(None),
            )
            .key(("vod-cat-all", source.key.as_str())),
        )
        .chain(groups.iter().map(|category| {
            let selected = group_id == Some(category.id.as_str());
            compact_chip(
                short(&category.name, 8),
                selected,
                selected && app.category_focus.is_some() && has_subcategories,
                search_hint,
                Msg::SelectVodCategory(Some(category.id.clone())),
            )
            .key(("vod-cat", source.key.as_str(), category.id.as_str()))
        }))
        .collect()
    } else {
        Category::ALL
            .iter()
            .map(|&category| {
                compact_chip(
                    category.label(english).to_owned(),
                    category == app.category,
                    false,
                    search_hint,
                    Msg::SelectCategory(category),
                )
                .key(("cat", category as u8))
            })
            .collect()
    };
    let categories_bar = row(categories)
        .key("discover-categories")
        .gap(6.0)
        .padding(Insets::xy(4.0, 6.0))
        .align(Align::Center)
        .fill_width()
        .scroll();

    let search = button(search_hint)
        .key("discover-search-btn")
        .height(Size::Fixed(38.0))
        .button_style(ButtonStyle::Tonal)
        .on_press(Msg::Edit(Purpose::Search))
        .on_secondary(Msg::Edit(Purpose::Search), search_hint);

    let mut top_controls = Vec::new();
    if let Some(source) = active_source.as_ref() {
        let ready = !app
            .current_vod_page()
            .map(|page| page.items.as_slice())
            .unwrap_or(&[])
            .is_empty();
        top_controls.push(
            button(short(&source.name, 10))
                .key(("home-source-switch", ready))
                .height(Size::Fixed(38.0))
                .icon(Icon::ChevronDown)
                .button_style(ButtonStyle::Tonal)
                .on_press_hint(
                    Msg::OpenHomeSources,
                    tr(english, "切源", "Source"),
                )
                .on_secondary(Msg::Edit(Purpose::Search), search_hint),
        );
    }
    top_controls.push(categories_bar);
    top_controls.push(search);

    let mut body = column([row(top_controls)
        .key("discover-source-bar")
        .gap(8.0)
        .padding(Insets::xy(SCROLL_TILE_PAD, 2.0))
        .align(Align::Center)
        .fill_width()])
    .key(("discover-body", app.category_focus))
    .gap(4.0)
    .fill();

    if let Some(source) = active_source {
        if let Some(group_id) = group_id {
            let children = app.vod_children(&source.key, group_id);
            if !children.is_empty() {
                let direct = (!app.is_vod_category_empty(&source.key, group_id)).then(|| {
                    compact_chip(
                        tr(english, "本类", "Main").to_owned(),
                        app.vod_selected_category.as_deref() == Some(group_id),
                        false,
                        search_hint,
                        Msg::SelectVodCategory(Some(group_id.to_owned())),
                    )
                    .key(("vod-direct", source.key.as_str(), group_id))
                });
                let subdivisions = direct.into_iter().chain(children.into_iter().map(|child| {
                    compact_chip(
                        short(&child.name, 10),
                        app.vod_selected_category.as_deref() == Some(child.id.as_str()),
                        false,
                        search_hint,
                        Msg::SelectVodCategory(Some(child.id.clone())),
                    )
                    .key(("vod-child", source.key.as_str(), child.id.as_str()))
                }));
                body = body.child(
                    row([
                        text(tr(english, "细分", "Sub"))
                            .style(Type::Caption)
                            .role(Role::OnSurfaceVariant),
                        row(subdivisions)
                            .gap(6.0)
                            .padding(Insets::xy(4.0, 6.0))
                            .align(Align::Center)
                            .fill_width()
                            .scroll(),
                    ])
                    .key(("vod-subcategories", source.key.as_str(), group_id))
                    .gap(6.0)
                    .padding(Insets::xy(SCROLL_TILE_PAD, 0.0))
                    .align(Align::Center)
                    .fill_width(),
                );
            }
        }
        let current_page = app.current_vod_page();
        let items = current_page
            .map(|page| page.items.as_slice())
            .unwrap_or(&[]);
        if items.is_empty() {
            if app.vod_loading {
                body = body.child(
                    row([
                        spinner(),
                        quiet(if english {
                            format!("Loading catalog from {}…", short(&source.name, 20))
                        } else {
                            format!("正在加载「{}」片库与分类…", short(&source.name, 18))
                        }),
                    ])
                    .gap(12.0)
                    .align(Align::Center)
                    .pad(16.0),
                );
            } else if let Some(error) = app.vod_error {
                body = body
                    .child(
                        text(api_error_text(english, error))
                            .role(Role::Error)
                            .wrap(),
                    )
                    .child(
                        row([
                            primary(tr(english, "重新加载", "Retry"), Msg::RefreshDiscover)
                                .on_secondary(Msg::Edit(Purpose::Search), search_hint)
                                .autofocus(),
                            button(tr(english, "选择片源", "Choose Source"))
                                .button_style(ButtonStyle::Tonal)
                                .fill_width()
                                .on_press(Msg::OpenHomeSources)
                                .on_secondary(Msg::Edit(Purpose::Search), search_hint),
                            button(tr(english, "手机扫码配源", "Phone Setup"))
                                .button_style(ButtonStyle::Tonal)
                                .fill_width()
                                .on_press(Msg::OpenCompanion)
                                .on_secondary(Msg::Edit(Purpose::Search), search_hint),
                        ])
                        .gap(10.0)
                        .fill_width(),
                    );
            } else {
                let empty_msg = if has_subcategories {
                    tr(
                        english,
                        "本类暂无影片，可以选上方细分分类。",
                        "No titles here. Try one of the subcategories above.",
                    )
                } else if app.vod_selected_category.is_some() {
                    tr(
                        english,
                        "当前分类暂无影片，可切换其他分类或回到「全部」。",
                        "No titles in this category. Pick another category or return to All.",
                    )
                } else {
                    tr(
                        english,
                        "该点播源暂未返回片库内容，可以重新加载或切换片源。",
                        "This source returned no titles. Reload or choose another source.",
                    )
                };
                let mut actions = Vec::new();
                if app.vod_selected_category.is_some() {
                    actions.push(
                        primary(
                            tr(english, "回到「全部」", "Show All"),
                            Msg::SelectVodCategory(None),
                        )
                        .on_secondary(Msg::Edit(Purpose::Search), search_hint)
                        .autofocus(),
                    );
                } else {
                    actions.push(
                        primary(tr(english, "重新加载", "Retry"), Msg::RefreshDiscover)
                            .on_secondary(Msg::Edit(Purpose::Search), search_hint)
                            .autofocus(),
                    );
                }
                actions.push(
                    button(tr(english, "选择片源", "Choose Source"))
                        .button_style(ButtonStyle::Tonal)
                        .fill_width()
                        .on_press(Msg::OpenHomeSources)
                        .on_secondary(Msg::Edit(Purpose::Search), search_hint),
                );
                actions.push(
                    button(tr(english, "手机扫码配源", "Phone Setup"))
                        .button_style(ButtonStyle::Tonal)
                        .fill_width()
                        .on_press(Msg::OpenCompanion)
                        .on_secondary(Msg::Edit(Purpose::Search), search_hint),
                );
                body = body
                    .child(wrap_note(empty_msg))
                    .child(row(actions).gap(10.0).fill_width());
            }
        } else {
            if app.vod_loading {
                body = body.child(
                    row([
                        spinner(),
                        text(if english {
                            format!("Refreshing {}…", short(&source.name, 20))
                        } else {
                            format!("正在同步「{}」最新片库…", short(&source.name, 18))
                        })
                        .style(Type::Caption)
                        .role(Role::OnSurfaceVariant),
                    ])
                    .gap(8.0)
                    .padding(Insets::xy(SCROLL_TILE_PAD, 0.0))
                    .align(Align::Center),
                );
            }
            let page_num = current_page
                .map(|page| page.page.max(1))
                .unwrap_or(app.vod_page.max(1));
            let page_count = current_page
                .map(|page| page.page_count.max(page_num))
                .unwrap_or(page_num);
            let cat_key = app.vod_selected_category.as_deref().unwrap_or("");
            let tiles: Vec<Element<Msg>> = items
                .iter()
                .enumerate()
                .map(|(index, card)| {
                    let mut detail_parts = Vec::new();
                    if let Some(kind) = card.type_name.as_deref().filter(|text| !text.is_empty()) {
                        detail_parts.push(kind);
                    }
                    if let Some(year) = card.film.year.as_deref().filter(|text| !text.is_empty()) {
                        detail_parts.push(year);
                    }
                    let subtitle = if detail_parts.is_empty() {
                        String::new()
                    } else {
                        short(&detail_parts.join(" · "), 16)
                    };
                    let badge = card
                        .film
                        .remarks
                        .as_deref()
                        .filter(|text| !text.is_empty())
                        .map(|text| short(text, 10));
                    let cached = card
                        .film
                        .poster
                        .as_deref()
                        .and_then(|url| app.posters.entry(url));
                    let mut card_el = poster_card(
                        short(&card.film.name, 18),
                        subtitle,
                        badge,
                        accent_color(&card.film.name),
                        cached,
                        POSTER_ART_HEIGHT,
                        POSTER_CARD_HEIGHT,
                        false,
                    )
                    .key(("vod-card", source.key.as_str(), cat_key, page_num, index))
                    .on_press_hint(
                        Msg::OpenVodCard(index),
                        tr(english, "选集播放", "Episodes"),
                    )
                    .on_secondary(Msg::Edit(Purpose::Search), search_hint);
                    if index == 0 && !(app.category_focus.is_some() && has_subcategories) {
                        card_el = card_el.autofocus();
                    }
                    card_el
                })
                .collect();
            let mut scroll_children = vec![grid(4, tiles).gap(14.0).fill_width()];
            if page_num > 1 || page_num < page_count {
                scroll_children.push(
                    row([
                        button(tr(english, "上一页", "Previous"))
                            .key("vod-prev-page")
                            .button_style(ButtonStyle::Tonal)
                            .on_press(Msg::VodPageDelta(-1))
                            .disabled(page_num <= 1 || app.vod_loading)
                            .on_secondary(Msg::Edit(Purpose::Search), search_hint),
                        quiet(if english {
                            format!("Page {page_num} / {page_count}")
                        } else {
                            format!("第 {page_num} / {page_count} 页")
                        }),
                        button(tr(english, "下一页", "Next"))
                            .key("vod-next-page")
                            .button_style(ButtonStyle::Tonal)
                            .on_press(Msg::VodPageDelta(1))
                            .disabled(page_num >= page_count || app.vod_loading)
                            .on_secondary(Msg::Edit(Purpose::Search), search_hint),
                    ])
                    .gap(12.0)
                    .align(Align::Center)
                    .justify(Justify::Center)
                    .fill_width(),
                );
            }
            body = body.child(
                column(scroll_children)
                    .key(("vod-grid", source.key.as_str(), cat_key, page_num))
                    .gap(14.0)
                    .pad(SCROLL_TILE_PAD)
                    .fill()
                    .scroll(),
            );
        }
    } else {
        let posters = app.current_posters();
        if posters.is_empty() {
            if app.discover_loading {
                body = body.child(
                    row([
                        spinner(),
                        quiet(tr(
                            english,
                            "正在加载热门片单与封面…",
                            "Loading trending posters…",
                        )),
                    ])
                    .gap(12.0)
                    .align(Align::Center)
                    .pad(16.0),
                );
            } else {
                let msg = app
                    .discover_error
                    .map(|error| api_error_text(english, error))
                    .unwrap_or_else(|| {
                        tr(
                            english,
                            "暂未拉取到热门片单，可检查网络后重试，或直接浏览你的百度/夸克网盘。",
                            "Could not load the discover wall. Retry or open your cloud drives.",
                        )
                    });
                body = body.child(wrap_note(msg)).child(
                    row([
                        primary(tr(english, "重新加载", "Retry"), Msg::RefreshDiscover)
                            .on_secondary(Msg::Edit(Purpose::Search), search_hint)
                            .autofocus(),
                        button(tr(english, "打开百度网盘", "Baidu Netdisk"))
                            .button_style(ButtonStyle::Tonal)
                            .fill_width()
                            .on_press(Msg::Tab(Tab::Baidu))
                            .on_secondary(Msg::Edit(Purpose::Search), search_hint),
                        button(tr(english, "打开夸克网盘", "Quark Drive"))
                            .button_style(ButtonStyle::Tonal)
                            .fill_width()
                            .on_press(Msg::Tab(Tab::Quark))
                            .on_secondary(Msg::Edit(Purpose::Search), search_hint),
                    ])
                    .gap(10.0)
                    .fill_width(),
                );
            }
        } else {
            if app.discover_loading {
                body = body.child(
                    row([
                        spinner(),
                        text(tr(english, "正在同步最新片单…", "Refreshing poster feed…"))
                            .style(Type::Caption)
                            .role(Role::OnSurfaceVariant),
                    ])
                    .gap(8.0)
                    .padding(Insets::xy(SCROLL_TILE_PAD, 0.0))
                    .align(Align::Center),
                );
            }
            let tiles: Vec<Element<Msg>> = posters
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    let subtitle = if item.subtitle.is_empty() {
                        String::new()
                    } else {
                        short(&item.subtitle, 16)
                    };
                    let badge = item.rating.as_deref().map(|rating| format!("★ {rating}"));
                    let cached = app.posters.entry(&item.cover);
                    let mut card_el = poster_card(
                        short(&item.title, 18),
                        subtitle,
                        badge,
                        accent_color(&item.title),
                        cached,
                        POSTER_ART_HEIGHT,
                        POSTER_CARD_HEIGHT,
                        false,
                    )
                    .key(("discover", app.category as u8, index))
                    .on_press_hint(Msg::OpenPoster(index), tr(english, "查看详情", "Details"))
                    .on_secondary(Msg::Edit(Purpose::Search), search_hint);
                    if index == 0 {
                        card_el = card_el.autofocus();
                    }
                    card_el
                })
                .collect();
            body = body.child(
                column([grid(4, tiles).gap(14.0).fill_width()])
                    .pad(SCROLL_TILE_PAD)
                    .fill()
                    .scroll(),
            );
        }
    }

    body.on_tertiary(Msg::RefreshDiscover, tr(english, "刷新", "Refresh"))
        .on_menu(Msg::OpenCompanion, tr(english, "手机配置", "Phone setup"))
}

fn poster_detail(app: &App) -> Element<Msg> {
    let english = app.english;
    let Some(poster) = app.selected_poster.as_ref() else {
        return quiet(tr(english, "未选择影片。", "No title selected."));
    };
    let cover_el = smart_poster_box(
        app.posters.entry(&poster.cover),
        &poster.title,
        accent_color(&poster.title),
        204.0,
        296.0,
        14.0,
    );

    let mut meta_parts = Vec::new();
    if let Some(rating) = poster.rating.as_deref() {
        meta_parts.push(format!("★ {rating}"));
    }
    if !poster.subtitle.is_empty() {
        meta_parts.push(poster.subtitle.clone());
    }
    let meta = meta_parts.join("  ·  ");

    let baidu_label = if app.cloud_accounts.baidu.is_some() {
        tr(english, "在我的百度网盘查找", "Find in my Baidu Netdisk")
    } else {
        tr(
            english,
            "登录百度网盘并查找",
            "Sign in & find in Baidu Netdisk",
        )
    };
    let quark_label = if app.cloud_accounts.quark.is_some() {
        tr(english, "在我的夸克网盘查找", "Find in my Quark Drive")
    } else {
        tr(
            english,
            "登录夸克网盘并查找",
            "Sign in & find in Quark Drive",
        )
    };

    let mut info = column([text(poster.title.clone()).style(Type::Headline)]).gap(10.0);
    if !meta.is_empty() {
        info = info.child(text(meta).style(Type::BodyStrong).role(Role::Primary));
    }
    if let Some(description) = poster.description.as_deref() {
        info = info.child(wrap_note(short(description, 170)));
    } else {
        info = info.child(wrap_note(tr(
            english,
            "点击下方可直接通过聚合片源点播，或在你的百度网盘、夸克网盘里检索播放。",
            "Stream via your configured sources or search directly inside your Baidu/Quark drives.",
        )));
    }
    info = info.child(divider());
    if app.has_media_source() {
        info = info
            .child(
                primary(
                    tr(english, "聚合搜片播放", "Search & Play Online"),
                    Msg::SearchPosterMedia,
                )
                .autofocus(),
            )
            .child(
                button(baidu_label)
                    .button_style(ButtonStyle::Tonal)
                    .fill_width()
                    .on_press(Msg::SearchPosterCloud(Provider::Baidu)),
            )
            .child(
                button(quark_label)
                    .button_style(ButtonStyle::Tonal)
                    .fill_width()
                    .on_press(Msg::SearchPosterCloud(Provider::Quark)),
            );
    } else {
        info = info
            .child(primary(baidu_label, Msg::SearchPosterCloud(Provider::Baidu)).autofocus())
            .child(
                button(quark_label)
                    .button_style(ButtonStyle::Tonal)
                    .fill_width()
                    .on_press(Msg::SearchPosterCloud(Provider::Quark)),
            )
            .child(
                button(tr(
                    english,
                    "手机扫码配置在线片源 / LibreTV",
                    "Phone Setup for Online Sources",
                ))
                .button_style(ButtonStyle::Tonal)
                .fill_width()
                .on_press(Msg::OpenCompanion),
            );
    }

    row([cover_el, info.pad(SCROLL_CONTROL_PAD).fill().scroll()])
        .gap(16.0)
        .pad(8.0)
        .align(Align::Start)
        .fill()
}

fn cloud_tab(app: &App, provider: Provider) -> Element<Msg> {
    let english = app.english;
    let search_hint = tr(english, "盘内搜索", "Search");
    let Some(account) = app.cloud_accounts.get(provider) else {
        return cloud_onboarding(provider, english);
    };
    let pane = app.cloud_pane(provider);
    let header_title = short(
        &format!("{}  ·  {}", account.username, pane.breadcrumb(english)),
        40,
    );
    let quality_badge = match (app.library.quality, english) {
        (cloud::Quality::Smooth480, false) => "480p 流畅",
        (cloud::Quality::Smooth480, true) => "480p",
        (cloud::Quality::Hd720, false) => "720p 高清",
        (cloud::Quality::Hd720, true) => "720p",
        (cloud::Quality::Original, false) => "原画直连",
        (cloud::Quality::Original, true) => "Original",
    };

    let mut actions = Vec::new();
    if pane.can_go_up() {
        actions.push(
            button(tr(english, "上级", "Up"))
                .height(Size::Fixed(38.0))
                .icon(Icon::ChevronLeft)
                .button_style(ButtonStyle::Tonal)
                .on_press(Msg::CloudUp(provider))
                .on_secondary(Msg::CloudEditSearch(provider), search_hint),
        );
    }
    actions.push(
        button(search_hint)
            .height(Size::Fixed(38.0))
            .button_style(ButtonStyle::Tonal)
            .on_press(Msg::CloudEditSearch(provider))
            .on_secondary(Msg::CloudEditSearch(provider), search_hint),
    );
    actions.push(
        button(tr(english, "刷新", "Refresh"))
            .height(Size::Fixed(38.0))
            .button_style(ButtonStyle::Tonal)
            .on_press(Msg::CloudRefresh(provider))
            .on_secondary(Msg::CloudEditSearch(provider), search_hint),
    );
    actions.push(
        button(if app.library.cloud_grid {
            tr(english, "封面", "Grid")
        } else {
            tr(english, "列表", "List")
        })
        .height(Size::Fixed(38.0))
        .button_style(ButtonStyle::Tonal)
        .on_press(Msg::ToggleCloudGrid)
        .on_secondary(Msg::CloudEditSearch(provider), search_hint),
    );
    actions.push(
        button(if app.library.cloud_video_only {
            tr(english, "仅视频", "Video")
        } else {
            tr(english, "全部", "All")
        })
        .height(Size::Fixed(38.0))
        .button_style(ButtonStyle::Tonal)
        .on_press(Msg::ToggleCloudVideoOnly)
        .on_secondary(Msg::CloudEditSearch(provider), search_hint),
    );
    let header_bar = row([
        text(header_title)
            .style(Type::Caption)
            .role(Role::OnSurfaceVariant)
            .fill_width(),
        text(quality_badge).style(Type::Caption).role(Role::Primary),
    ])
    .gap(8.0)
    .padding(Insets::xy(SCROLL_TILE_PAD, 0.0))
    .align(Align::Center)
    .fill_width();

    let toolbar = row(actions)
        .gap(8.0)
        .padding(Insets::xy(SCROLL_TILE_PAD, 2.0))
        .align(Align::Center)
        .fill_width();

    let mut body = column([header_bar, toolbar]).gap(6.0).fill();

    if let Some(name) = pane.resolving.as_deref() {
        body = body.child(
            row([
                spinner(),
                text(if english {
                    format!("Resolving stream: {}…", short(name, 34))
                } else {
                    format!("正在获取播放流：{}…", short(name, 30))
                })
                .role(Role::Primary),
            ])
            .gap(10.0)
            .align(Align::Center),
        );
    }

    if let Some(error) = pane.error {
        body = body.child(text(cloud_error_text(english, error)).role(Role::Error).wrap());
        if error == cloud::Error::AuthExpired {
            body = body.child(
                row([
                    primary(
                        tr(english, "重新扫码登录", "Scan QR Again"),
                        Msg::StartQrLogin(provider),
                    )
                    .on_secondary(Msg::CloudEditSearch(provider), search_hint)
                    .autofocus(),
                    button(tr(english, "手机网页更新 Cookie", "Update via Phone"))
                        .button_style(ButtonStyle::Tonal)
                        .fill_width()
                        .on_press(Msg::OpenCompanion)
                        .on_secondary(Msg::CloudEditSearch(provider), search_hint),
                ])
                .gap(10.0)
                .fill_width(),
            );
        } else if pane.last_failed_resolve.is_some() {
            body = body.child(
                row([
                    primary(
                        tr(english, "重试播放", "Retry Playback"),
                        Msg::CloudRetryResolve(provider),
                    )
                    .on_secondary(Msg::CloudEditSearch(provider), search_hint)
                    .autofocus(),
                    button(tr(english, "切换画质重试", "Switch Quality"))
                        .button_style(ButtonStyle::Tonal)
                        .fill_width()
                        .on_press(Msg::CloudSwitchQualityRetry(provider))
                        .on_secondary(Msg::CloudEditSearch(provider), search_hint),
                ])
                .gap(10.0)
                .fill_width(),
            );
        } else {
            body = body.child(
                primary(tr(english, "重试", "Retry"), Msg::CloudRefresh(provider))
                    .on_secondary(Msg::CloudEditSearch(provider), search_hint)
                    .autofocus(),
            );
        }
    }

    if pane.loading && pane.items.is_empty() {
        body = body.child(
            row([
                spinner(),
                quiet(tr(english, "正在读取网盘内容…", "Loading cloud files…")),
            ])
            .gap(10.0)
            .align(Align::Center)
            .pad(12.0),
        );
    } else if pane.items.is_empty() && pane.error.is_none() {
        let empty_text = if pane.search_query.is_some() {
            tr(
                english,
                "盘内没有找到匹配的视频或目录。",
                "No matching videos or folders found.",
            )
        } else if app.library.cloud_video_only {
            tr(
                english,
                "当前目录没有视频或子目录，可切换为「全部文件」查看。",
                "No videos or folders here. Switch to All files to view everything.",
            )
        } else {
            tr(english, "当前目录为空。", "This folder is empty.")
        };
        body = body.child(wrap_note(empty_text));
    } else if !pane.items.is_empty() {
        let mut list_content = if app.library.cloud_grid {
            let tiles: Vec<Element<Msg>> = pane
                .items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    let fallback_color = if item.is_dir {
                        provider_folder_color(provider)
                    } else if item.is_video {
                        accent_color(&item.name)
                    } else {
                        rgb(0x3a4350)
                    };
                    let (badge, detail, cached) = if item.is_dir {
                        (
                            Some(tr(english, "目录", "Folder").to_owned()),
                            tr(english, "打开目录", "Open folder").to_owned(),
                            None,
                        )
                    } else if item.is_video {
                        let badge = item
                            .duration_sec
                            .filter(|&secs| secs > 0)
                            .map(|secs| time(secs * 1000))
                            .unwrap_or_else(|| cloud::format_size(item.size));
                        let detail = format!(
                            "{} · {}",
                            cloud::format_size(item.size),
                            tr(english, "视频", "Video")
                        );
                        let cached = item
                            .thumb
                            .as_deref()
                            .and_then(|thumb| app.posters.entry(thumb));
                        (Some(badge), detail, cached)
                    } else {
                        (
                            Some(tr(english, "文件", "File").to_owned()),
                            cloud::format_size(item.size),
                            None,
                        )
                    };

                    let mut item_tile = poster_card(
                        short(&item.name, 22),
                        detail,
                        badge,
                        fallback_color,
                        cached,
                        CLOUD_ART_HEIGHT,
                        CLOUD_CARD_HEIGHT,
                        item.is_dir,
                    )
                    .key(("cloud", provider as u8, index));

                    if item.is_dir {
                        item_tile = item_tile
                            .on_press_hint(
                                Msg::CloudOpen(provider, index),
                                tr(english, "打开", "Open"),
                            )
                            .on_secondary(Msg::CloudEditSearch(provider), search_hint);
                    } else if item.is_video {
                        item_tile = item_tile
                            .on_press_hint(
                                Msg::CloudOpen(provider, index),
                                tr(english, "播放", "Play"),
                            )
                            .on_secondary(Msg::CloudEditSearch(provider), search_hint);
                    } else {
                        item_tile = item_tile.disabled(true);
                    }
                    if index == 0 {
                        item_tile = item_tile.autofocus();
                    }
                    item_tile
                })
                .collect();
            column([grid(3, tiles).gap(14.0).fill_width()])
                .gap(10.0)
                .pad(SCROLL_TILE_PAD)
                .fill()
                .scroll()
        } else {
            let rows: Vec<Element<Msg>> = pane
                .items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    let prefix = if item.is_dir {
                        tr(english, "[目录] ", "[DIR] ")
                    } else if item.is_video {
                        tr(english, "[视频] ", "[VID] ")
                    } else {
                        ""
                    };
                    let detail = if item.is_dir {
                        tr(english, "文件夹", "Folder").to_owned()
                    } else if let Some(secs) = item.duration_sec.filter(|&s| s > 0) {
                        format!("{}  ·  {}", cloud::format_size(item.size), time(secs * 1000))
                    } else {
                        cloud::format_size(item.size)
                    };
                    let mut row_el = list_row(format!("{prefix}{}", short(&item.name, 42)))
                        .key(("cloud-row", provider as u8, index))
                        .detail(detail);
                    if item.is_dir || item.is_video {
                        row_el = row_el
                            .chevron()
                            .on_press_hint(
                                Msg::CloudOpen(provider, index),
                                if item.is_dir {
                                    tr(english, "打开", "Open")
                                } else {
                                    tr(english, "播放", "Play")
                                },
                            )
                            .on_secondary(Msg::CloudEditSearch(provider), search_hint);
                    } else {
                        row_el = row_el.disabled(true);
                    }
                    if index == 0 {
                        row_el = row_el.autofocus();
                    }
                    row_el
                })
                .collect();
            column(rows)
                .gap(6.0)
                .pad(SCROLL_CONTROL_PAD)
                .fill()
                .scroll()
        };
        if pane.has_more {
            list_content = list_content.child(
                button(if pane.loading {
                    tr(english, "加载中…", "Loading…")
                } else {
                    tr(english, "加载更多", "Load more")
                })
                .button_style(ButtonStyle::Tonal)
                .fill_width()
                .disabled(pane.loading)
                .on_press(Msg::CloudNextPage(provider))
                .on_secondary(Msg::CloudEditSearch(provider), search_hint),
            );
        }
        body = body.child(list_content);
    }

    body.on_tertiary(Msg::CloudRefresh(provider), tr(english, "刷新", "Refresh"))
        .on_menu(Msg::OpenCompanion, tr(english, "手机配置", "Phone setup"))
}

fn cloud_onboarding(provider: Provider, english: bool) -> Element<Msg> {
    let (headline, desc, tip) = match (provider, english) {
        (Provider::Baidu, false) => (
            "连接你的百度网盘",
            "用手机百度网盘 App 扫一扫二维码，即可浏览网盘目录封面并直接流畅播放视频。",
            "默认启用 480p 流畅转码流，适合掌机屏幕和 Wi-Fi；可在设置中随时切换 720p 或原画。",
        ),
        (Provider::Baidu, true) => (
            "Connect Baidu Netdisk",
            "Scan a QR code with the Baidu Netdisk mobile app to browse covers and stream your videos.",
            "Defaults to smooth 480p HLS for handheld screens; switch to 720p or Original in Settings.",
        ),
        (Provider::Quark, false) => (
            "连接你的夸克网盘",
            "用手机夸克 App 扫一扫二维码，即可读取你的夸克网盘目录、缩略图并直接播放剧集。",
            "支持目录内自动识别下一集和播放断点续播；若扫码受限也可通过局域网网页填入 Cookie。",
        ),
        (Provider::Quark, true) => (
            "Connect Quark Drive",
            "Scan a QR code with the Quark mobile app to browse folders, thumbnails, and play your videos.",
            "Supports auto next-episode playback and resume; LAN cookie import is also available as backup.",
        ),
    };
    let panel = card(
        column([
            text(headline).style(Type::Headline),
            wrap_note(desc),
            spacer().height(Size::Fixed(6.0)),
            row([
                primary(
                    tr(english, "手机扫码登录", "Sign in with QR Code"),
                    Msg::StartQrLogin(provider),
                )
                .autofocus(),
                button(tr(
                    english,
                    "局域网网页配置 Cookie (备用)",
                    "Phone Web Cookie Setup",
                ))
                .button_style(ButtonStyle::Tonal)
                .fill_width()
                .on_press(Msg::OpenCompanion),
            ])
            .gap(12.0)
            .fill_width(),
            divider(),
            wrap_note(tip),
        ])
        .gap(12.0)
        .fill_width(),
    )
    .fill_width();
    column([panel])
        .gap(12.0)
        .pad(SCROLL_CONTROL_PAD)
        .fill()
        .scroll()
}

fn qr_card(path: Option<&std::path::PathBuf>, empty_label: Element<Msg>) -> Element<Msg> {
    let inner = if let Some(path) = path {
        image(ImageSource::File(path.clone()))
            .aspect(1.0)
            .fit(Fit::Contain)
            .radius(0.0)
            .width(Size::Fixed(220.0))
    } else {
        empty_label
    };
    custom(move |painter, rect, _| {
        painter.shadow(rect.x, rect.y, rect.w, rect.h, 16.0, 10.0, 0.5);
        painter.rect(rect.x, rect.y, rect.w, rect.h, 16.0, rgb(0xFFFFFF));
    })
    .width(Size::Fixed(248.0))
    .height(Size::Fixed(248.0))
    .pipe(|bg| stack([bg, column([inner]).center().fill()]).width(Size::Fixed(248.0)).height(Size::Fixed(248.0)))
}

trait PipeExt: Sized {
    fn pipe<R>(self, f: impl FnOnce(Self) -> R) -> R {
        f(self)
    }
}
impl<T> PipeExt for T {}

fn qr_login(app: &App) -> Element<Msg> {
    let english = app.english;
    let Some(state) = app.qr_state.as_ref() else {
        return quiet(tr(english, "未启动扫码登录。", "QR sign-in inactive."));
    };
    let qr_box = qr_card(
        state.png_path.as_ref(),
        column([
            spinner(),
            text(tr(english, "正在获取二维码…", "Fetching QR code…"))
                .style(Type::Caption)
                .role(Role::OnPrimary),
        ])
        .gap(12.0)
        .center()
        .width(Size::Fixed(220.0))
        .height(Size::Fixed(220.0)),
    );

    let status_el = match state.phase {
        QrPhase::Starting => quiet(tr(english, "正在连接登录服务器…", "Contacting login service…")),
        QrPhase::Waiting => text(tr(
            english,
            "等待扫码… 请打开手机 App 扫一扫",
            "Waiting for scan… Open mobile app to scan",
        ))
        .role(Role::Primary)
        .wrap(),
        QrPhase::Scanned => text(tr(
            english,
            "已扫码！请在手机上点击「确认登录」",
            "Scanned! Tap Confirm on your phone",
        ))
        .role(Role::Success)
        .wrap(),
        QrPhase::Finishing => text(tr(
            english,
            "授权成功，正在读取网盘账号信息…",
            "Confirmed, loading cloud account…",
        ))
        .role(Role::Success)
        .wrap(),
        QrPhase::Expired => text(tr(
            english,
            "二维码已过期，请点击下方刷新。",
            "QR code expired. Refresh to generate a new one.",
        ))
        .role(Role::Error)
        .wrap(),
        QrPhase::Canceled => text(tr(
            english,
            "手机端取消了登录，可刷新二维码重试。",
            "Login canceled on phone. Refresh to try again.",
        ))
        .role(Role::Error)
        .wrap(),
        QrPhase::Failed => text(
            state
                .error
                .map(|error| cloud_error_text(english, error))
                .unwrap_or_else(|| {
                    tr(
                        english,
                        "二维码登录遇到错误，请重试或改用手机网页配置。",
                        "QR login failed. Retry or use Phone Web Setup.",
                    )
                }),
        )
        .role(Role::Error)
        .wrap(),
    };

    let app_name = state.provider.app_name(english);
    let guide = if english {
        format!("1. Open {app_name} and tap Scan.\n2. Scan the QR code on the left and confirm.\n3. Your drive files will open automatically.")
    } else {
        format!("1. 打开{app_name}，点击右上角「扫一扫」\n2. 扫描左侧二维码并在手机端点击确认\n3. 登录成功后自动进入你的网盘封面墙")
    };

    let refresh_btn = primary(tr(english, "刷新二维码", "Refresh QR"), Msg::RefreshQr);
    let companion_btn = button(tr(
        english,
        "改用手机网页配置 (备用)",
        "Use Phone Web Setup",
    ))
    .button_style(ButtonStyle::Tonal)
    .fill_width()
    .on_press(Msg::OpenCompanion);

    let info = column([
        text(state.provider.label(english)).style(Type::Headline),
        status_el,
        wrap_note(guide),
        spacer().height(Size::Fixed(6.0)),
        if matches!(
            state.phase,
            QrPhase::Expired | QrPhase::Canceled | QrPhase::Failed
        ) {
            refresh_btn.autofocus()
        } else {
            refresh_btn
        },
        companion_btn,
    ])
    .gap(12.0)
    .fill();

    row([qr_box, info.pad(SCROLL_CONTROL_PAD).scroll()])
        .gap(14.0)
        .pad(8.0)
        .align(Align::Start)
        .fill()
}

fn companion(app: &App) -> Element<Msg> {
    let english = app.english;
    let Some(state) = app.companion.as_ref() else {
        return column([
            text(tr(
                english,
                "无法启动局域网配置服务，请检查 Wi-Fi 连接。",
                "Could not start LAN setup server. Check Wi-Fi.",
            ))
            .role(Role::Error)
            .wrap(),
            primary(tr(english, "返回", "Back"), Msg::Back).autofocus(),
        ])
        .gap(12.0);
    };
    let qr_box = qr_card(
        state.png_path.as_ref(),
        column([text("QR unavailable").role(Role::OnPrimary)])
            .center()
            .width(Size::Fixed(220.0))
            .height(Size::Fixed(220.0)),
    );

    let baidu_status = app
        .cloud_accounts
        .baidu
        .as_ref()
        .map(|acc| acc.username.as_str())
        .unwrap_or_else(|| tr(english, "未连接", "Not linked"));
    let quark_status = app
        .cloud_accounts
        .quark
        .as_ref()
        .map(|acc| acc.username.as_str())
        .unwrap_or_else(|| tr(english, "未连接", "Not linked"));

    let mut info = column([
        text(tr(english, "手机扫码快捷配置", "Phone LAN Companion")).style(Type::Headline),
        text(state.server.url.clone())
            .style(Type::Title)
            .role(Role::Primary),
        wrap_note(tr(
            english,
            "手机与掌机连接同一 Wi-Fi，扫码或在浏览器打开上方网址，可批量粘贴点播源并一键测源筛选，也可粘贴百度/夸克 Cookie、LibreTV 或片源 JSON。",
            "Connect your phone to the same Wi-Fi, scan or open the URL above to batch-paste and test custom VOD sources, or paste Baidu/Quark cookies and LibreTV settings.",
        )),
    ])
    .gap(10.0)
    .fill();

    for (is_error, status) in &state.messages {
        info = info.child(
            text(status.clone())
                .role(if *is_error { Role::Error } else { Role::Success })
                .wrap(),
        );
    }
    if !state.verifying.is_empty() {
        info = info.child(
            row([
                spinner(),
                quiet(tr(english, "正在校验网盘 Cookie…", "Verifying cookie…")),
            ])
            .gap(8.0)
            .align(Align::Center),
        );
    }
    info = info
        .child(divider())
        .child(wrap_note(if english {
            format!(
                "Custom VOD: {}  ·  Baidu: {baidu_status}  ·  Quark: {quark_status}",
                app.library.custom_sources.len()
            )
        } else {
            format!(
                "自定义点播源：{} 个  ·  百度：{baidu_status}  ·  夸克：{quark_status}",
                app.library.custom_sources.len()
            )
        }))
        .child(primary(tr(english, "完成并返回", "Done"), Msg::Back).autofocus());

    row([qr_box, info.pad(SCROLL_CONTROL_PAD).scroll()])
        .gap(14.0)
        .pad(8.0)
        .align(Align::Start)
        .fill()
}

fn recent_tab(app: &App) -> Element<Msg> {
    let english = app.english;
    let quick = row([
        primary(tr(english, "聚合搜片", "Search"), Msg::Edit(Purpose::Search)),
        button(tr(english, "播放直链", "Open Link"))
            .button_style(ButtonStyle::Tonal)
            .fill_width()
            .on_press(Msg::Edit(Purpose::Address)),
        button(tr(english, "手机扫码配置", "Phone Setup"))
            .button_style(ButtonStyle::Tonal)
            .fill_width()
            .on_press(Msg::OpenCompanion),
    ])
    .gap(10.0)
    .fill_width();

    let mut content = column([quick])
        .gap(10.0)
        .pad(SCROLL_CONTROL_PAD)
        .fill()
        .scroll();
    let mut focused = false;

    if !app.library.cloud_history.is_empty() {
        content = content.child(section(tr(english, "网盘继续观看", "Continue Cloud Videos")));
        for (index, item) in app.library.cloud_history.iter().take(8).enumerate() {
            let tag = item.provider.label(english);
            let detail = if item.position_ms > 0 {
                format!("{tag} · {} · {}", item.folder_name, time(item.position_ms))
            } else {
                format!("{tag} · {}", item.folder_name)
            };
            let ratio = (item.duration_ms > 0)
                .then(|| (item.position_ms as f32 / item.duration_ms as f32).clamp(0.03, 1.0));
            let row_el = list_row(short(&item.item.name, 42))
                .key(("recent-cloud", index))
                .detail(detail)
                .chevron()
                .on_press_hint(Msg::ContinueCloud(index), tr(english, "继续播放", "Resume"));
            let row_el = if !focused {
                focused = true;
                row_el.autofocus()
            } else {
                row_el
            };
            content = content.child(if let Some(ratio) = ratio {
                column([row_el, progress(ratio).fill_width()]).gap(4.0).fill_width()
            } else {
                row_el
            });
        }
    }

    let films = app.recent_films();
    if !films.is_empty() {
        content = content.child(section(tr(english, "影视点播记录", "Continue Shows")));
        for (index, item) in films.into_iter().take(8).enumerate() {
            let number = item.episode.saturating_add(1);
            let ep = if english {
                format!("Episode {number}")
            } else {
                format!("第 {number} 集")
            };
            let detail = if item.position_ms > 0 {
                format!("{ep}  ·  {}", time(item.position_ms))
            } else {
                ep
            };
            let ratio = (item.duration_ms > 0)
                .then(|| (item.position_ms as f32 / item.duration_ms as f32).clamp(0.03, 1.0));
            let row_el = list_row(item.film.name.clone())
                .key(("recent-film", index))
                .detail(detail)
                .chevron()
                .on_press_hint(Msg::ContinueFilm(index), tr(english, "继续观看", "Continue"));
            let row_el = if !focused {
                focused = true;
                row_el.autofocus()
            } else {
                row_el
            };
            let thumb = item
                .film
                .poster
                .as_deref()
                .and_then(|url| app.posters.entry(url))
                .map(|cached| {
                    smart_poster_box(
                        Some(cached),
                        &item.film.name,
                        accent_color(&item.film.name),
                        44.0,
                        62.0,
                        8.0,
                    )
                });
            let main_col = if let Some(ratio) = ratio {
                column([row_el, progress(ratio).fill_width()])
                    .gap(5.0)
                    .fill_width()
            } else {
                row_el
            };
            let entry = if let Some(thumb) = thumb {
                row([thumb, main_col])
                    .gap(10.0)
                    .align(Align::Center)
                    .fill_width()
            } else {
                main_col
            };
            content = content.child(entry);
        }
    }

    if !focused {
        content = content
            .child(divider())
            .child(wrap_note(tr(
                english,
                "你在「发现」、「百度网盘」或「夸克网盘」看过的影片会自动记录进度并出现在这里。",
                "Videos you watch from Discover, Baidu Netdisk, or Quark Drive will appear here with resume progress.",
            )));
    }
    content.children(notice(app))
}

fn favorites_tab(app: &App) -> Element<Msg> {
    let english = app.english;
    let mut content = column([])
        .gap(8.0)
        .pad(SCROLL_CONTROL_PAD)
        .fill()
        .scroll()
        .children(notice(app));
    if app.favorites.is_empty() {
        return content
            .child(section(tr(english, "还没有收藏", "No favorites yet")))
            .child(wrap_note(tr(
                english,
                "打开选集页，可以收藏整部影片或单独一集。",
                "Open the Episodes page to save the whole title or an individual episode.",
            )))
            .child(
                button(tr(english, "去发现", "Browse titles"))
                    .button_style(ButtonStyle::Tonal)
                    .on_press(Msg::Tab(Tab::Discover))
                    .autofocus(),
            );
    }
    for (index, favorite) in app.favorites.iter().enumerate() {
        let source = short(&favorite.film.source_name, 20);
        let name = short(&favorite.film.name, 20);
        let (title, detail, action) = match &favorite.episode {
            Some(episode) => {
                let label = episode_label(episode.title.as_deref(), episode.key, english);
                (
                    format!("{name} · {}", short(&label, 11)),
                    source,
                    tr(english, "播放", "Play"),
                )
            }
            None => (
                name,
                format!("{} · {source}", tr(english, "整部", "Full title")),
                tr(english, "查看选集", "Episodes"),
            ),
        };
        let item = list_row(title)
            .key((
                "favorite",
                &favorite.source,
                &favorite.film.source_key,
                &favorite.film.vod_id,
                favorite.episode.as_ref(),
            ))
            .detail(detail)
            .fill_width()
            .chevron()
            .on_press_hint(Msg::OpenFavorite(index), action)
            .on_secondary(Msg::RemoveFavorite(index), tr(english, "移出收藏", "Remove"));
        let thumb = smart_poster_box(
            favorite
                .film
                .poster
                .as_deref()
                .and_then(|url| app.posters.entry(url)),
            &favorite.film.name,
            accent_color(&favorite.film.name),
            44.0,
            62.0,
            8.0,
        );
        content = content.child(
            row([
                thumb,
                if index == 0 { item.autofocus() } else { item },
                button(tr(english, "移除", "Remove"))
                    .key((
                        "remove-favorite",
                        &favorite.source,
                        &favorite.film.source_key,
                        &favorite.film.vod_id,
                        favorite.episode.as_ref(),
                    ))
                    .button_style(ButtonStyle::Outlined)
                    .on_press_hint(
                        Msg::RemoveFavorite(index),
                        tr(english, "移出收藏", "Remove"),
                    )
                    .on_secondary(
                        Msg::RemoveFavorite(index),
                        tr(english, "移出收藏", "Remove"),
                    ),
            ])
            .gap(10.0)
            .align(Align::Center)
            .fill_width(),
        );
    }
    content
}

fn settings_tab(app: &App) -> Element<Msg> {
    let english = app.english;
    let busy = app.media_task_busy;

    let baidu_detail = app
        .cloud_accounts
        .baidu
        .as_ref()
        .map(|acc| {
            if english {
                format!("Signed in as {} · press to re-scan", acc.username)
            } else {
                format!("已登录：{}（按 A 重新扫码）", acc.username)
            }
        })
        .unwrap_or_else(|| tr(english, "未登录（按 A 扫码登录）", "Not signed in").to_owned());

    let quark_detail = app
        .cloud_accounts
        .quark
        .as_ref()
        .map(|acc| {
            if english {
                format!("Signed in as {} · press to re-scan", acc.username)
            } else {
                format!("已登录：{}（按 A 重新扫码）", acc.username)
            }
        })
        .unwrap_or_else(|| tr(english, "未登录（按 A 扫码登录）", "Not signed in").to_owned());

    let server_detail = if app.library.server.is_empty() {
        tr(english, "未配置（可选）", "Not configured (optional)").to_owned()
    } else {
        app.library.server.clone()
    };
    let manifest_detail = if app.library.source_manifest.is_empty() {
        tr(english, "未配置（可选）", "Not configured (optional)").to_owned()
    } else {
        short(&app.library.source_manifest, 44)
    };
    let custom_sources_detail = if app.library.custom_sources.is_empty() {
        tr(
            english,
            "未添加（按 A 手机扫码批量粘贴与一键测源）",
            "None (press A for phone batch paste & source test)",
        )
        .to_owned()
    } else {
        let names: Vec<&str> = app
            .library
            .custom_sources
            .iter()
            .take(3)
            .map(|source| source.name.as_str())
            .collect();
        let count = app.library.custom_sources.len();
        let joined = names.join(if english { ", " } else { "、" });
        let summary = if english {
            if count > 3 {
                format!("{count} saved: {joined}… (press A to manage)")
            } else {
                format!("{count} saved: {joined} (press A to manage)")
            }
        } else if count > 3 {
            format!("已保存 {count} 个：{joined} 等（按 A 手机管理）")
        } else {
            format!("已保存 {count} 个：{joined}（按 A 手机管理）")
        };
        short(&summary, 46)
    };

    let mut content = column([
        section(tr(english, "网盘账号与快捷配置", "Cloud Accounts & Setup")),
        list_row(tr(english, "手机扫码配置 (推荐)", "Phone LAN Setup"))
            .detail(tr(
                english,
                "局域网网页批量粘贴点播源、一键测源或填入网盘 Cookie",
                "Batch-paste & test VOD sources or paste cloud cookies",
            ))
            .chevron()
            .on_press(Msg::OpenCompanion)
            .autofocus(),
        list_row(tr(english, "百度网盘账号", "Baidu Netdisk"))
            .detail(baidu_detail)
            .chevron()
            .on_press(Msg::StartQrLogin(Provider::Baidu)),
        list_row(tr(english, "夸克网盘账号", "Quark Drive"))
            .detail(quark_detail)
            .chevron()
            .on_press(Msg::StartQrLogin(Provider::Quark)),
    ])
    .gap(8.0)
    .pad(SCROLL_CONTROL_PAD)
    .fill()
    .scroll();

    if app.cloud_accounts.baidu.is_some() || app.cloud_accounts.quark.is_some() {
        let mut signouts = Vec::new();
        if app.cloud_accounts.baidu.is_some() {
            signouts.push(
                button(tr(english, "退出百度网盘", "Sign out Baidu"))
                    .button_style(ButtonStyle::Tonal)
                    .fill_width()
                    .on_press(Msg::CloudSignOut(Provider::Baidu)),
            );
        }
        if app.cloud_accounts.quark.is_some() {
            signouts.push(
                button(tr(english, "退出夸克网盘", "Sign out Quark"))
                    .button_style(ButtonStyle::Tonal)
                    .fill_width()
                    .on_press(Msg::CloudSignOut(Provider::Quark)),
            );
        }
        content = content.child(row(signouts).gap(10.0).fill_width());
    }

    content = content
        .child(section(tr(english, "网盘浏览与播放", "Cloud Playback")))
        .child(
            list_row(tr(english, "网盘播放画质", "Cloud Stream Quality"))
                .detail(app.library.quality.label(english))
                .chevron()
                .on_press(Msg::CycleQuality),
        )
        .child(
            list_row(tr(english, "网盘默认封面墙视图", "Cloud Cover Grid"))
                .with_switch(app.library.cloud_grid)
                .on_press(Msg::ToggleCloudGrid),
        )
        .child(
            list_row(tr(english, "网盘仅显示目录与视频", "Videos & Folders Only"))
                .with_switch(app.library.cloud_video_only)
                .on_press(Msg::ToggleCloudVideoOnly),
        )
        .child(section(tr(english, "在线点播源 (可选)", "Online Sources (Optional)")))
        .child(
            list_row(tr(english, "本地自定义点播源", "Local Custom Sources"))
                .detail(custom_sources_detail)
                .chevron()
                .on_press(Msg::OpenCompanion)
                .disabled(busy),
        )
        .child(
            list_row(tr(english, "LibreTV 服务地址", "LibreTV Server"))
                .detail(server_detail)
                .chevron()
                .on_press_hint(Msg::Edit(Purpose::Server), tr(english, "编辑", "Edit"))
                .disabled(busy),
        )
        .child(
            list_row(tr(english, "直连片源 JSON 地址", "Direct Source JSON"))
                .detail(manifest_detail)
                .chevron()
                .on_press_hint(Msg::Edit(Purpose::Manifest), tr(english, "编辑", "Edit"))
                .disabled(busy),
        )
        .child(
            list_row(tr(
                english,
                "通过 LibreTV 代理播放",
                "Play via LibreTV Proxy",
            ))
            .with_switch(app.library.proxy)
            .on_press(Msg::ToggleProxy)
            .disabled(busy || app.library.server.is_empty()),
        )
        .child(
            list_row(tr(english, "清除 LibreTV 登录", "Clear LibreTV Sign-In"))
                .on_press(Msg::SignOut)
                .disabled(busy || app.library.server.is_empty()),
        );

    if !app.library.custom_sources.is_empty() {
        content = content.child(
            list_row(tr(english, "清空本地自定义点播源", "Clear Local Custom Sources"))
                .on_press(Msg::ClearCustomSources)
                .disabled(busy),
        );
    }

    if busy {
        content = content.child(quiet(tr(english, "正在测试连接…", "Connecting…")));
    } else if app.has_media_source() {
        let test_label = if app.library.server.is_empty() && !app.library.custom_sources.is_empty()
        {
            tr(english, "一键检测本地点播源", "Test Local Custom Sources")
        } else {
            tr(english, "测试在线源连接", "Test Online Sources")
        };
        content = content.child(primary(test_label, Msg::TestConnection));
    }
    if let Some(count) = app.connected_sources {
        let feedback = if english {
            format!("{count} sources available")
        } else {
            format!("连接成功，{count} 个点播源可用")
        };
        content = content.child(text(feedback).role(Role::Success));
    }
    content
        .children(notice(app))
        .child(quiet(tr(
            english,
            "随时按掌机 FN 键退出掌帧。",
            "Press the handheld FN key anytime to exit PalmReel.",
        )))
}

fn results(app: &App) -> Element<Msg> {
    let english = app.english;
    let mut content = column([
        row([
            text(app.query.clone()).style(Type::Title).fill_width(),
            button(tr(english, "改关键词", "Edit Query"))
                .height(Size::Fixed(38.0))
                .button_style(ButtonStyle::Tonal)
                .on_press(Msg::Edit(Purpose::Search))
                .disabled(app.media_task_busy),
        ])
        .align(Align::Center)
        .gap(12.0),
        divider(),
    ])
    .gap(8.0)
    .fill();
    if app.media_task_busy {
        return content.child(
            row([
                spinner(),
                quiet(tr(english, "正在聚合搜索片源…", "Searching sources…")),
            ])
            .gap(10.0)
            .align(Align::Center),
        );
    }
    if let Some(message) = notice(app) {
        content = content.child(message);
        if matches!(app.notice, Some((Notice::NoMediaSource, _))) {
            return content.child(
                row([
                    primary(
                        tr(english, "在百度网盘搜索", "Search Baidu"),
                        Msg::SearchQueryInCloud(Provider::Baidu),
                    )
                    .autofocus(),
                    button(tr(english, "在夸克网盘搜索", "Search Quark"))
                        .button_style(ButtonStyle::Tonal)
                        .fill_width()
                        .on_press(Msg::SearchQueryInCloud(Provider::Quark)),
                    button(tr(english, "手机扫码配源", "Phone Setup"))
                        .button_style(ButtonStyle::Tonal)
                        .fill_width()
                        .on_press(Msg::OpenCompanion),
                ])
                .gap(10.0)
                .fill_width(),
            );
        }
        if app.retry.is_some() {
            content = content
                .child(primary(tr(english, "重试搜索", "Retry Search"), Msg::Retry).autofocus());
        }
        return content;
    }
    if app.results.is_empty() {
        return content
            .child(text(tr(english, "没有找到在线片源", "No titles found")).style(Type::Headline))
            .child(wrap_note(tr(
                english,
                "可换更短的关键词，或直接去你的百度/夸克网盘查找。",
                "Try a shorter keyword or check your Baidu/Quark drives.",
            )))
            .child(
                row([
                    button(tr(english, "在百度网盘搜索", "Search Baidu"))
                        .button_style(ButtonStyle::Tonal)
                        .fill_width()
                        .on_press(Msg::SearchQueryInCloud(Provider::Baidu))
                        .autofocus(),
                    button(tr(english, "在夸克网盘搜索", "Search Quark"))
                        .button_style(ButtonStyle::Tonal)
                        .fill_width()
                        .on_press(Msg::SearchQueryInCloud(Provider::Quark)),
                ])
                .gap(10.0)
                .fill_width(),
            );
    }
    if app.failures > 0 {
        let warning = if english {
            format!("{} sources did not respond", app.failures)
        } else {
            format!("{} 个来源暂未返回结果", app.failures)
        };
        content = content.child(quiet(warning));
    }
    let start = app.result_page * RESULT_ROWS;
    let tiles: Vec<Element<Msg>> = app
        .results
        .iter()
        .enumerate()
        .skip(start)
        .take(RESULT_ROWS)
        .map(|(index, film)| {
            let cached = film
                .poster
                .as_deref()
                .and_then(|url| app.posters.entry(url));
            let mut card_tile = poster_card(
                short(&film.name, 18),
                short(&film_subtitle(film), 18),
                Some(short(&film.source_name, 8)),
                accent_color(&film.name),
                cached,
                POSTER_ART_HEIGHT,
                POSTER_CARD_HEIGHT,
                false,
            )
            .key(("result", index))
            .on_press_hint(Msg::Film(index), tr(english, "查看剧集", "Episodes"));
            if index == start {
                card_tile = card_tile.autofocus();
            }
            card_tile
        })
        .collect();
    content
        .child(
            column([grid(4, tiles).gap(14.0).fill_width()])
                .pad(SCROLL_TILE_PAD)
                .fill()
                .scroll(),
        )
        .children(pagination(
            app.result_page,
            app.results.len().div_ceil(RESULT_ROWS),
            Msg::ResultPage,
            english,
        ))
        .on_page(Msg::ResultPage)
}

fn details(app: &App) -> Element<Msg> {
    let english = app.english;
    let mut content = column([]).gap(12.0).pad(SCROLL_CONTROL_PAD).fill().scroll();

    if let Some(film) = app.film.as_ref() {
        let cached = film
            .poster
            .as_deref()
            .and_then(|url| app.posters.entry(url));
        let poster_el = smart_poster_box(
            cached,
            &film.name,
            accent_color(&film.name),
            152.0,
            220.0,
            12.0,
        );
        let subtitle = film_subtitle(film);
        let synopsis = app
            .detail
            .as_ref()
            .and_then(|detail| detail.synopsis.as_deref())
            .filter(|text| !text.trim().is_empty())
            .map(|text| short(text, 108));

        let mut meta = column([text(short(&film.name, 28)).style(Type::Headline)]).gap(6.0);
        if !subtitle.is_empty() {
            meta = meta.child(text(subtitle).style(Type::Caption).role(Role::Primary));
        }
        if let Some(synopsis) = synopsis {
            meta = meta.child(
                text(synopsis)
                    .style(Type::Caption)
                    .role(Role::OnSurfaceVariant)
                    .wrap(),
            );
        }

        if let Some(detail) = app.detail.as_ref() {
            let saved_title = app.is_favorite(None);
            let watched = app.last_watched_for_film(film);
            let cta_episode = watched
                .and_then(|(ep_idx, pos_ms)| {
                    detail
                        .episodes
                        .iter()
                        .find(|ep| ep.key == ep_idx)
                        .map(|ep| (ep, pos_ms))
                })
                .or_else(|| detail.episodes.first().map(|ep| (ep, 0)));

            let mut actions = Vec::new();
            if let Some((ep, pos_ms)) = cta_episode {
                let ep_name = short(&episode_title(ep, english), 10);
                let cta_label = if watched.is_some() && pos_ms > 0 {
                    if english {
                        format!("Resume {ep_name} · {}", time(pos_ms))
                    } else {
                        format!("继续 {ep_name} · {}", time(pos_ms))
                    }
                } else if english {
                    format!("Play {ep_name}")
                } else {
                    format!("立即播放 · {ep_name}")
                };
                actions.push(
                    button(cta_label)
                        .key(("hero-play", ep.key))
                        .button_style(ButtonStyle::Filled)
                        .fill_width()
                        .on_press(Msg::Play(ep.key))
                        .autofocus(),
                );
            }
            let save_title = if saved_title {
                tr(english, "已收藏", "Saved")
            } else {
                tr(english, "收藏整部", "Save")
            };
            actions.push(
                button(save_title)
                    .key("favorite-title")
                    .icon(if saved_title { Icon::Check } else { Icon::Star })
                    .button_style(ButtonStyle::Tonal)
                    .on_press(Msg::ToggleFavorite(None)),
            );
            meta = meta.child(spacer().height(Size::Fixed(4.0))).child(
                row(actions).gap(10.0).align(Align::Center).fill_width(),
            );
        }

        content = content.child(
            row([poster_el, meta.fill_width()])
                .gap(16.0)
                .align(Align::Start)
                .fill_width(),
        );
    }

    if app.media_task_busy {
        return content.child(
            row([
                spinner(),
                quiet(tr(english, "正在加载剧集…", "Loading episodes…")),
            ])
            .gap(10.0)
            .align(Align::Center),
        );
    }
    let had_error = app.notice.is_some();
    content = content.children(notice(app));
    let Some(detail) = app.detail.as_ref() else {
        if had_error && app.retry.is_some() {
            content =
                content.child(primary(tr(english, "重新加载", "Reload"), Msg::Retry).autofocus());
        }
        return content;
    };

    let watched_key = app
        .film
        .as_ref()
        .and_then(|film| app.last_watched_for_film(film))
        .map(|(ep_idx, _)| ep_idx);
    let ep_total = detail.episodes.len();
    let header_left = if english {
        format!("Episodes ({ep_total})")
    } else {
        format!("选集（共 {ep_total} 集）")
    };
    content = content
        .child(divider())
        .child(
            row([
                text(header_left).style(Type::BodyStrong).fill_width(),
                text(tr(english, "X 收藏单集 · L/R 翻页", "X Save · L/R Page"))
                    .style(Type::Caption)
                    .role(Role::OnSurfaceVariant),
            ])
            .align(Align::Center)
            .fill_width(),
        );

    let start = app.episode_page * EPISODE_ROWS;
    let selected = detail
        .episodes
        .iter()
        .skip(start)
        .take(EPISODE_ROWS)
        .map(|episode| {
            let saved = app.is_favorite(Some(episode));
            let is_watched = watched_key == Some(episode.key);
            let favorite_action = if saved {
                tr(english, "取消收藏", "Remove saved")
            } else {
                tr(english, "收藏此集", "Save episode")
            };
            let mut btn = button(short(&episode_title(episode, english), 10))
                .key(episode.key)
                .button_style(if is_watched {
                    ButtonStyle::Outlined
                } else {
                    ButtonStyle::Tonal
                })
                .fill_width()
                .on_press_hint(Msg::Play(episode.key), tr(english, "播放", "Play"))
                .on_secondary(Msg::ToggleFavorite(Some(episode.key)), favorite_action);
            if saved {
                btn = btn.icon(Icon::Star);
            }
            btn
        });
    content
        .child(grid(4, selected.collect()).fill_width().gap(10.0))
        .children(pagination(
            app.episode_page,
            detail.episodes.len().div_ceil(EPISODE_ROWS),
            Msg::EpisodePage,
            english,
        ))
        .on_page(Msg::EpisodePage)
}

fn pagination(
    page: usize,
    pages: usize,
    message: fn(i8) -> Msg,
    english: bool,
) -> Option<Element<Msg>> {
    (pages > 1).then(|| {
        row([
            button(tr(english, "上一页", "Previous"))
                .on_press(message(-1))
                .disabled(page == 0),
            quiet(format!("{} / {pages}", page + 1)),
            button(tr(english, "下一页", "Next"))
                .on_press(message(1))
                .disabled(page + 1 >= pages),
        ])
        .gap(12.0)
        .align(Align::Center)
        .justify(Justify::Center)
        .fill_width()
    })
}

fn edit(app: &App, editor: &Editor) -> Element<Msg> {
    let english = app.english;
    let cancel_hint = tr(english, "取消输入", "Cancel");
    let title = match editor.purpose {
        Purpose::Server => tr(english, "LibreTV 服务地址", "LibreTV Server Address"),
        Purpose::Manifest => tr(english, "直连片源 JSON 地址", "Direct Source JSON URL"),
        Purpose::Password => tr(english, "登录 LibreTV", "Sign in to LibreTV"),
        Purpose::Search => tr(english, "聚合搜片", "Search Titles"),
        Purpose::BaiduSearch => tr(english, "搜索百度网盘", "Search Baidu Netdisk"),
        Purpose::QuarkSearch => tr(english, "搜索夸克网盘", "Search Quark Drive"),
        Purpose::Address => tr(english, "播放链接", "Open Video Link"),
    };
    let placeholder = match editor.purpose {
        Purpose::Server => "https://libretv.example.com",
        Purpose::Manifest => "https://example.com/sources.json",
        Purpose::Password => tr(english, "站点密码", "Server password"),
        Purpose::Search | Purpose::BaiduSearch | Purpose::QuarkSearch => {
            tr(english, "片名或关键词", "Title or keyword")
        }
        Purpose::Address => "https://…/video.m3u8",
    };
    let current = field(
        short_tail(&editor.keys.text, if editor.keys.masked { 24 } else { 58 }),
        placeholder,
    )
    .masked(editor.keys.masked)
    .height(Size::Fixed(51.0));
    let mut content = column([current]).gap(10.0).fill();
    if let Some(message) = notice(app) {
        content = content.child(message);
    } else if editor.purpose == Purpose::Password {
        content = content.child(quiet(short(&app.library.server, 60)));
    } else if editor.purpose.supports_pinyin() && editor.chinese {
        let help = if editor.syllable.is_empty() {
            tr(
                english,
                "输入一个音节，然后选字。",
                "Type one syllable, then choose a character.",
            )
            .to_owned()
        } else {
            let text = editor.syllable.as_str();
            if editor.candidates(app.dictionary.as_ref()).is_empty() {
                if english {
                    format!("{text}  ·  Keep typing to find a character")
                } else {
                    format!("{text}  ·  继续输入以匹配汉字")
                }
            } else if english {
                format!("Pinyin: {text}  ·  Up to pick · L/R pages · B del")
            } else {
                format!("拼音：{text}  ·  按 ↑ 选字 · L/R 翻页 · B 删拼音")
            }
        };
        content = content.child(quiet(help));
    }
    let candidates = editor.candidates(app.dictionary.as_ref());
    if !candidates.is_empty() {
        let start = CANDIDATES * editor.page;
        let mut choices = Vec::with_capacity(CANDIDATES + 2);
        choices.push(
            button(tr(english, "前页", "Prev"))
                .key("cand-prev")
                .on_press(Msg::Candidates(-1))
                .on_secondary(Msg::CancelEdit, cancel_hint)
                .disabled(editor.page == 0),
        );
        choices.extend(
            candidates
                .iter()
                .skip(start)
                .take(CANDIDATES)
                .enumerate()
                .map(|(offset, character)| {
                    button(character.to_string())
                        .key(("cand-ch", offset))
                        .button_style(ButtonStyle::Tonal)
                        .on_press_hint(Msg::Commit(*character), tr(english, "选字", "Commit"))
                        .on_secondary(Msg::CancelEdit, cancel_hint)
                }),
        );
        choices.push(
            button(tr(english, "后页", "Next"))
                .key("cand-next")
                .on_press(Msg::Candidates(1))
                .on_secondary(Msg::CancelEdit, cancel_hint)
                .disabled(start + CANDIDATES >= candidates.len()),
        );
        content = content.child(row(choices).key("kbd-cand").gap(5.0).fill_width());
    }
    let mut rows = editor.keys.rows();
    if !editor.purpose.supports_pinyin() && editor.keys.symbols {
        rows[1][0] = Key::Char('!');
    }
    if editor.purpose.is_url() && !editor.keys.symbols {
        rows[2][9] = Key::Char(':');
        rows[3][9] = Key::Char('/');
    }
    let keyboard = rows.into_iter().enumerate().map(|(index, keys)| {
        row(keys.into_iter().enumerate().map(|(offset, key)| {
            let label = match key {
                Key::Char(character) => character.to_string(),
                Key::Shift if editor.purpose.supports_pinyin() => {
                    if editor.chinese {
                        tr(english, "转英文", "English").into()
                    } else {
                        tr(english, "转拼音", "Pinyin").into()
                    }
                }
                Key::Shift => {
                    if editor.keys.shift {
                        tr(english, "小写", "Lower").into()
                    } else {
                        tr(english, "大写", "Upper").into()
                    }
                }
                Key::Symbols => {
                    if editor.keys.symbols {
                        "ABC".into()
                    } else {
                        "#+=".into()
                    }
                }
                Key::Space => tr(english, "空格", "Space").into(),
                Key::Backspace => tr(english, "删除", "Delete").into(),
                Key::Done => match editor.purpose {
                    Purpose::Server => tr(english, "连接", "Connect"),
                    Purpose::Manifest => tr(english, "保存", "Save"),
                    Purpose::Search | Purpose::BaiduSearch | Purpose::QuarkSearch => {
                        tr(english, "搜索", "Search")
                    }
                    Purpose::Password => tr(english, "登录", "Sign in"),
                    Purpose::Address => tr(english, "播放", "Play"),
                }
                .into(),
            };
            let style = if key == Key::Done {
                ButtonStyle::Filled
            } else {
                ButtonStyle::Tonal
            };
            let allow_empty = matches!(editor.purpose, Purpose::Manifest | Purpose::Server);
            let disabled = (key == Key::Done
                && ((!allow_empty && editor.keys.text.trim().is_empty())
                    || !editor.syllable.is_empty()))
                || (key == Key::Shift
                    && editor.purpose.supports_pinyin()
                    && app.dictionary.is_none());
            let input = button(label)
                .button_style(style)
                .width(Size::Fill(key.width()))
                .height(Size::Fixed(56.0))
                .disabled(disabled)
                .key((index, offset))
                .on_press(Msg::Type(KeyboardMsg::Key(key)))
                .on_secondary(Msg::CancelEdit, cancel_hint);
            if index == 1 && offset == 0 {
                input.autofocus()
            } else {
                input
            }
        }))
        .key(("kbd-row", index))
        .gap(6.0)
        .fill_width()
    });
    content = content
        .child(column(keyboard).key("kbd-grid").gap(6.0).fill_width())
        .pad(SCROLL_CONTROL_PAD)
        .on_text(|input| Msg::Type(KeyboardMsg::Text(input)))
        .on_back_hint(
            Msg::Type(KeyboardMsg::Back),
            tr(english, "删除 / 返回", "Delete / back"),
        )
        .on_page(Msg::Candidates)
        .scroll();
    page(title)
        .key(("keyboard", editor.purpose as u8))
        .no_status()
        .body(content)
        .overlay(toast_overlay(app))
        .on_back(Msg::CancelEdit)
        .into()
}

fn player(app: &App) -> Element<Msg> {
    let english = app.english;
    let Some(active) = app.active.as_ref() else {
        return page(app_name(english)).on_back(Msg::Back).into();
    };
    let media = &active.media;
    let title = short(&active.title(), 38);
    let image_frame = media.video_frame();
    let position = media.position().unwrap_or(0);
    let duration = media.duration().unwrap_or(0);
    let at = if duration == 0 {
        time(position)
    } else {
        format!("{} / {}", time(position), time(duration))
    };
    let ratio = if duration == 0 {
        0.0
    } else {
        (position as f32 / duration as f32).clamp(0.0, 1.0)
    };
    let has_next = active.has_next(app.detail.as_ref());

    let stage = custom(move |painter, rect, _| {
        painter.rect(rect.x, rect.y, rect.w, rect.h, 0.0, rgb(0x050608));
        if let Some(frame) = image_frame {
            frame.draw(painter, rect);
        }
    })
    .key("player-stage")
    .fill();

    if let Some(error) = media.error {
        let mut buttons = vec![primary(
            tr(english, "重试播放", "Retry Playback"),
            Msg::RetryPlayback,
        )
        .autofocus()];
        if active.is_cloud() {
            buttons.push(
                button(tr(english, "切换画质重试", "Switch Quality"))
                    .button_style(ButtonStyle::Tonal)
                    .fill_width()
                    .on_press(Msg::SwitchQualityRetry),
            );
        } else if active.is_film()
            && !app.library.server.is_empty()
            && active.request.proxy.is_none()
            && matches!(
                error,
                playback::Error::Connection | playback::Error::Timeout | playback::Error::Format
            )
        {
            buttons.push(
                button(tr(
                    english,
                    "通过 LibreTV 代理播放",
                    "Play via LibreTV proxy",
                ))
                .button_style(ButtonStyle::Tonal)
                .fill_width()
                .on_press(Msg::RetryWithProxy),
            );
        }
        buttons.push(
            button(tr(english, "返回", "Back"))
                .button_style(ButtonStyle::Tonal)
                .fill_width()
                .on_press(Msg::Back),
        );
        let mut panel_items = vec![
            text(title).style(Type::Title).text_align(Align::Center),
            text(play_error(english, error))
                .role(Role::Error)
                .wrap()
                .text_align(Align::Center),
        ];
        if let Some(detail) = media.error_detail.as_deref() {
            panel_items.push(
                quiet(short(detail, 140))
                    .wrap()
                    .text_align(Align::Center),
            );
        }
        panel_items.push(spacer().height(Size::Fixed(4.0)));
        panel_items.push(row(buttons).gap(10.0).fill_width());
        let panel = card(
            column(panel_items)
                .gap(10.0)
                .align(Align::Center)
                .fill_width(),
        )
        .max_width(540.0)
        .pad(20.0);
        let dim = custom(|painter, rect, _| {
            painter.rect(rect.x, rect.y, rect.w, rect.h, 0.0, alpha(rgb(0x050608), 0.72));
        })
        .fill();
        return stack([stage, dim, column([panel]).fill().center().pad(24.0)])
            .key((Route::Playback, "error"))
            .fill()
            .on_back_hint(Msg::Back, tr(english, "返回", "Back"));
    }

    if media.ended() {
        let status_text = if has_next {
            if let Some(secs) = active.auto_next_remaining_secs().filter(|&s| s > 0) {
                if english {
                    format!("Finished  ·  Playing next in {secs}s…")
                } else {
                    format!("播放完毕  ·  {secs} 秒后自动连播下一集…")
                }
            } else {
                tr(english, "播放完毕，即将播放下一集…", "Finished, starting next…").to_owned()
            }
        } else {
            tr(english, "播放完毕", "Finished").to_owned()
        };
        let mut buttons = Vec::new();
        if has_next {
            let next_label = if active.is_cloud() {
                tr(english, "下一个视频", "Next video")
            } else {
                tr(english, "下一集", "Next episode")
            };
            buttons.push(primary(next_label, Msg::NextVideo).autofocus());
            buttons.push(
                button(tr(english, "重新播放", "Replay"))
                    .button_style(ButtonStyle::Tonal)
                    .fill_width()
                    .on_press(Msg::ReplayVideo),
            );
        } else {
            buttons.push(primary(tr(english, "重新播放", "Replay"), Msg::ReplayVideo).autofocus());
        }
        buttons.push(
            button(tr(english, "返回", "Back"))
                .button_style(ButtonStyle::Tonal)
                .fill_width()
                .on_press(Msg::Back),
        );
        let panel = card(
            column([
                text(title).style(Type::Title).text_align(Align::Center),
                text(status_text)
                    .role(Role::Primary)
                    .wrap()
                    .text_align(Align::Center),
                progress(1.0).fill_width(),
                spacer().height(Size::Fixed(4.0)),
                row(buttons).gap(10.0).fill_width(),
            ])
            .gap(10.0)
            .align(Align::Center)
            .fill_width(),
        )
        .max_width(520.0)
        .pad(20.0);
        let dim = custom(|painter, rect, _| {
            painter.rect(rect.x, rect.y, rect.w, rect.h, 0.0, alpha(rgb(0x050608), 0.72));
        })
        .fill();
        return stack([stage, dim, column([panel]).fill().center().pad(24.0)])
            .key((Route::Playback, "ended"))
            .fill()
            .on_back_hint(Msg::Back, tr(english, "返回", "Back"));
    }

    let pause_label = if media.paused {
        tr(english, "继续", "Play")
    } else {
        tr(english, "暂停", "Pause")
    };
    let mut controls = custom(|_, _, _| {})
        .key("player-controls")
        .fill()
        .autofocus()
        .on_press_hint(Msg::Pause, pause_label)
        .on_menu(Msg::ToggleHud, tr(english, "信息栏", "HUD"))
        .on_back_hint(Msg::Back, tr(english, "返回", "Back"));
    if media.seekable() {
        controls = controls.on_adjust(Msg::Skip);
    }
    if active.is_cloud() {
        controls = controls.on_secondary(Msg::SwitchQualityRetry, tr(english, "切画质", "Quality"));
    } else {
        controls = controls.on_secondary(Msg::ToggleHud, tr(english, "信息栏", "HUD"));
    }
    if has_next {
        controls = controls.on_tertiary(
            Msg::NextVideo,
            if active.is_cloud() {
                tr(english, "下一个", "Next")
            } else {
                tr(english, "下一集", "Next ep")
            },
        );
    }

    let mut layers = vec![stage, controls];
    if image_frame.is_none() {
        layers.push(
            column([
                spinner(),
                text(tr(english, "正在打开视频…", "Opening video…")).style(Type::Title),
                quiet(active.label.clone()),
            ])
            .gap(10.0)
            .fill()
            .center(),
        );
    }

    if active.hud_shown() {
        let state_text = if media.seek_failed {
            tr(english, "无法跳到该位置", "Could not seek").to_owned()
        } else if media.paused {
            tr(english, "已暂停", "Paused").to_owned()
        } else if image_frame.is_some() && media.info.buffering < 100 {
            if english {
                format!("Buffering {}%", media.info.buffering)
            } else {
                format!("正在缓冲 {}%", media.info.buffering)
            }
        } else {
            active.label.clone()
        };
        let mut hint_parts = vec![if media.paused {
            tr(english, "A 继续", "A Play")
        } else {
            tr(english, "A 暂停", "A Pause")
        }];
        if media.seekable() {
            hint_parts.push(tr(english, "←→ 进退10秒", "L/R ±10s"));
        }
        if active.is_cloud() {
            hint_parts.push(tr(english, "X 切画质", "X Quality"));
        }
        if has_next {
            hint_parts.push(if active.is_cloud() {
                tr(english, "Y 下一个", "Y Next")
            } else {
                tr(english, "Y 下一集", "Y Next ep")
            });
        }
        hint_parts.push(tr(english, "START 隐藏栏", "START Hide"));
        hint_parts.push(tr(english, "B 返回", "B Back"));

        let top_bg = custom(|painter, rect, _| {
            painter.gradient_v(
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                rgba(0x0A090E, 224),
                rgba(0x0A090E, 0),
            );
        })
        .fill();
        let top_bar = stack([
            top_bg,
            row([
                text(title).style(Type::Title).fill_width(),
                text(active.label.clone())
                    .style(Type::Caption)
                    .role(Role::Primary),
            ])
            .gap(12.0)
            .align(Align::Center)
            .padding(Insets {
                top: 14.0,
                right: 22.0,
                bottom: 20.0,
                left: 22.0,
            })
            .fill_width(),
        ])
        .fill_width();

        let bottom_bg = custom(|painter, rect, _| {
            let split = rect.h * 0.34;
            painter.gradient_v(
                rect.x,
                rect.y,
                rect.w,
                split,
                rgba(0x0A090E, 0),
                rgba(0x0A090E, 178),
            );
            painter.gradient_v(
                rect.x,
                rect.y + split,
                rect.w,
                (rect.h - split).max(0.0),
                rgba(0x0A090E, 178),
                rgba(0x0A090E, 238),
            );
        })
        .fill();
        let bottom_bar = stack([
            bottom_bg,
            column([
                row([
                    text(state_text).style(Type::BodyStrong).fill_width(),
                    text(at)
                        .style(Type::Caption)
                        .role(Role::OnSurfaceVariant),
                ])
                .align(Align::Center)
                .gap(12.0),
                progress(ratio).fill_width(),
                text(hint_parts.join("  ·  "))
                    .style(Type::Caption)
                    .role(Role::OnSurfaceVariant),
            ])
            .gap(8.0)
            .padding(Insets {
                top: 28.0,
                right: 22.0,
                bottom: 14.0,
                left: 22.0,
            })
            .fill_width(),
        ])
        .fill_width();

        layers.push(column([top_bar, spacer().fill(), bottom_bar]).fill());
    }

    if let Some(t) = toast_overlay(app) {
        layers.push(t);
    }

    stack(layers).key((Route::Playback, "live")).fill()
}

fn notice(app: &App) -> Option<Element<Msg>> {
    let (notice, api_error) = app.notice?;
    let english = app.english;
    match notice {
        Notice::SignedOut => {
            return Some(
                text(tr(english, "已清除 LibreTV 本机登录。", "Saved sign-in cleared."))
                    .role(Role::Success),
            );
        }
        Notice::ManifestUpdated => {
            return Some(
                text(tr(english, "直连片源已更新。", "Direct sources updated."))
                    .role(Role::Success),
            );
        }
        Notice::CustomSourcesCleared => {
            return Some(
                text(tr(
                    english,
                    "已清空本地自定义点播源。",
                    "Local custom sources cleared.",
                ))
                .role(Role::Success),
            );
        }
        Notice::CloudSignedOut(provider) => {
            let msg = if english {
                format!("Signed out of {}.", provider.label(true))
            } else {
                format!("已退出{}登录。", provider.label(false))
            };
            return Some(text(msg).role(Role::Success));
        }
        _ => {}
    }
    let message = match notice {
        Notice::Api => api_error.map(|error| api_error_text(english, error))?,
        Notice::Save => tr(
            english,
            "无法读写本地设置或进度。",
            "Could not read or save local data.",
        ),
        Notice::BadUrl => tr(
            english,
            "链接格式无效，请输入 http:// 或 https:// 链接。",
            "Enter a valid http:// or https:// link.",
        ),
        Notice::ProxyWithoutSession => tr(
            english,
            "使用 LibreTV 代理播放前，请先登录。",
            "Sign in to your LibreTV server before using proxy playback.",
        ),
        Notice::EpisodeMissing => tr(
            english,
            "这一集已不在列表中，请重新选集。",
            "This episode is no longer listed. Choose another episode.",
        ),
        Notice::FavoriteServerChanged => tr(
            english,
            "在设置中恢复原 LibreTV 服务地址后，即可打开这条收藏。",
            "Restore the original LibreTV server address in Settings to open this favorite.",
        ),
        Notice::AllSourcesFailed => tr(
            english,
            "所有搜索来源均未返回结果，请稍后重试。",
            "All sources failed to respond. Try again later.",
        ),
        Notice::NoMediaSource => tr(
            english,
            "尚未配置在线点播源。你可以直接用百度/夸克网盘看片，或通过「手机扫码配置」批量粘贴点播源并一键测源。",
            "No online source configured yet. Use Baidu/Quark Drive or open Phone Setup to batch-paste and test custom VOD sources.",
        ),
        Notice::SignedOut
        | Notice::ManifestUpdated
        | Notice::CustomSourcesCleared
        | Notice::CloudSignedOut(_) => unreachable!(),
    };
    Some(text(message).role(Role::Error).wrap())
}

fn cloud_error_text(english: bool, error: cloud::Error) -> &'static str {
    match error {
        cloud::Error::AuthExpired => tr(
            english,
            "网盘登录态已失效，请重新扫码或通过手机网页更新 Cookie。",
            "Cloud session expired. Scan QR again or update cookie via Phone Setup.",
        ),
        cloud::Error::Network => tr(
            english,
            "网络请求失败，请检查 Wi-Fi 连接。",
            "Network error. Check your Wi-Fi connection.",
        ),
        cloud::Error::Timeout => tr(
            english,
            "网盘响应超时，请稍后再试。",
            "Request timed out. Please try again.",
        ),
        cloud::Error::RateLimited => tr(
            english,
            "网盘接口触发风控或限流，请稍后再试或切换画质。",
            "Rate limited by cloud drive. Wait a moment or try another quality.",
        ),
        cloud::Error::Transcoding => tr(
            english,
            "百度网盘正在转码该视频，请稍后重试或切换为「原画直连」。",
            "Cloud drive is still transcoding this video. Retry later or switch to Original Direct.",
        ),
        cloud::Error::NotPlayable => tr(
            english,
            "该文件暂无法获取播放地址，可尝试切换画质（480p / 原画）。",
            "Could not obtain stream URL. Try switching quality (480p / Original).",
        ),
        cloud::Error::InvalidResponse => tr(
            english,
            "网盘返回数据异常，请刷新重试。",
            "Unexpected response from cloud drive. Refresh to retry.",
        ),
    }
}

fn api_error_text(english: bool, error: api::Error) -> &'static str {
    match error {
        api::Error::InvalidServer => tr(
            english,
            "请输入有效的服务地址，例如 https://tv.example.com。",
            "Enter a valid address, such as https://tv.example.com.",
        ),
        api::Error::LoginRequired => tr(
            english,
            "需要输入密码才能连接这个 LibreTV 服务。",
            "This LibreTV server requires a password.",
        ),
        api::Error::PasswordRejected => tr(
            english,
            "密码不正确，请重试。",
            "Incorrect password. Try again.",
        ),
        api::Error::RateLimited => tr(
            english,
            "尝试次数过多，请稍后再试。",
            "Too many attempts. Try again later.",
        ),
        api::Error::ServerNotConfigured => tr(
            english,
            "服务端尚未设置 PASSWORD。",
            "Set PASSWORD on the LibreTV server.",
        ),
        api::Error::EmptySources => tr(
            english,
            "未找到可用的点播源，请检查服务端配置或直连片源 JSON。",
            "No playable sources found. Check server or source JSON config.",
        ),
        api::Error::NoEpisodes => tr(
            english,
            "当前来源没有可播放的剧集。",
            "No playable episodes are available from this source.",
        ),
        api::Error::Network => tr(
            english,
            "无法连接网络，请检查 Wi-Fi 或服务地址。",
            "Connection failed. Check Wi-Fi or server address.",
        ),
        api::Error::Timeout => tr(
            english,
            "连接超时，请再试一次。",
            "The request timed out. Try again.",
        ),
        api::Error::InvalidResponse => tr(
            english,
            "响应无法读取，请检查地址或稍后重试。",
            "Unexpected response. Check the URL or try again.",
        ),
    }
}

fn play_error(english: bool, error: playback::Error) -> &'static str {
    match error {
        playback::Error::Runtime => tr(
            english,
            "媒体运行时未就绪。请检查 Gizlet OS 版本。",
            "Media runtime unavailable. Check your Gizlet OS version.",
        ),
        playback::Error::MissingPlugin | playback::Error::Incompatible => tr(
            english,
            "播放模块不可用，请重新安装完整应用。",
            "Playback module unavailable. Reinstall the complete app.",
        ),
        playback::Error::NoAudio => tr(
            english,
            "无法打开音频输出。",
            "Could not open audio output.",
        ),
        playback::Error::Codec => tr(
            english,
            "设备不支持该编码，可尝试切回 480p 流畅转码流。",
            "Unsupported codec. Try switching to 480p smooth transcode.",
        ),
        playback::Error::Session => tr(
            english,
            "播放会话已过期，请重试或重新登录。",
            "Playback session expired. Retry or sign in again.",
        ),
        playback::Error::Connection | playback::Error::Timeout => tr(
            english,
            "取流中断，请检查网络后重试或切换画质。",
            "Stream interrupted. Retry or switch quality.",
        ),
        playback::Error::Format => tr(
            english,
            "无法播放该视频。可切换画质、检查链接或更换来源。",
            "Could not play the video. Switch quality or try another source.",
        ),
    }
}

pub(super) fn episode_title(episode: &Episode, english: bool) -> String {
    episode_label(episode.title.as_deref(), episode.key, english)
}

fn episode_label(title: Option<&str>, key: usize, english: bool) -> String {
    title
        .filter(|title| !title.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let number = key.saturating_add(1);
            if english {
                format!("Episode {number}")
            } else {
                format!("第 {number} 集")
            }
        })
}

fn film_subtitle(film: &Film) -> String {
    [film.year.as_deref(), film.remarks.as_deref()]
        .into_iter()
        .flatten()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn provider_folder_color(provider: Provider) -> Color {
    match provider {
        Provider::Baidu => rgb(0x2B72CC),
        Provider::Quark => rgb(0x6D54CC),
    }
}

fn accent_color(seed: &str) -> Color {
    const PALETTE: [u32; 8] = [
        0x2D5F7E, 0x45568F, 0x2F7468, 0x8F5338, 0x734573, 0x3D6282, 0x8C4752, 0x436E4E,
    ];
    let hash = seed
        .bytes()
        .fold(0usize, |acc, byte| acc.wrapping_mul(31).wrapping_add(byte as usize));
    rgb(PALETTE[hash % PALETTE.len()])
}

fn primary(label: &str, message: Msg) -> Element<Msg> {
    button(label)
        .button_style(ButtonStyle::Filled)
        .fill_width()
        .on_press(message)
}

fn quiet(value: impl Into<String>) -> Element<Msg> {
    text(value).style(Type::Body).role(Role::OnSurfaceVariant)
}

fn wrap_note(value: impl Into<String>) -> Element<Msg> {
    quiet(value).wrap()
}

fn short(value: &str, limit: usize) -> String {
    let mut chars = value.chars();
    let mut result: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

fn short_tail(value: &str, limit: usize) -> String {
    let count = value.chars().count();
    if count <= limit {
        return value.to_owned();
    }
    std::iter::once('…')
        .chain(value.chars().skip(count - limit))
        .collect()
}

fn time(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    if seconds < 3600 {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    } else {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    }
}

fn tr(english: bool, chinese: &'static str, translated: &'static str) -> &'static str {
    if english {
        translated
    } else {
        chinese
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_fit_avoids_cropping_mismatched_aspect_ratios() {
        // Portrait poster (2:3) inside portrait box fills cleanly with Cover
        assert_eq!(smart_fit_for(Some((280, 420)), true), Fit::Cover);
        // Square or landscape preview inside portrait box uses Contain so edges are never cropped
        assert_eq!(smart_fit_for(Some((300, 300)), true), Fit::Cover);
        assert_eq!(smart_fit_for(Some((360, 200)), true), Fit::Contain);
        assert_eq!(smart_fit_for(Some((320, 260)), true), Fit::Contain);
        // Cloud widescreen card: landscape uses Cover, portrait uses Contain
        assert_eq!(smart_fit_for(Some((360, 202)), false), Fit::Cover);
        assert_eq!(smart_fit_for(Some((240, 340)), false), Fit::Contain);
        // Unknown dimensions stay safe with Contain
        assert_eq!(smart_fit_for(None, true), Fit::Contain);
    }
}
