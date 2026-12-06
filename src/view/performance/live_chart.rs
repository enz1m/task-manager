use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use enzui_core::chart::{DomainPolicy, Series, decimate, smooth_spline};
use enzui_widgets::area_chart::{AreaChartKey, AreaChartTokens, ChartCurve, EnzAreaChart};
use enzui_widgets::chart_geometry::{PlotGeometry, plot_geometry_with};
use enzui_widgets::focus_button::{FocusStatus, focus_button_maybe};
use enzui_widgets::viewport_gate::ViewportGate;
use iced::advanced::graphics::geometry::Renderer as _;
use iced::advanced::renderer::{NodeId, Track, TrackAnimation};
use iced::advanced::widget::{Tree, tree};
use iced::advanced::{Layout, Shell, Widget, layout, mouse, renderer};
use iced::widget::canvas::{self, Frame, LineCap, LineJoin, Path, Stroke};
use iced::{Color, Element, Event, Length, Point, Rectangle, Renderer, Size, Vector};

use super::*;

/// Duration of each per-sample render-lane slide-in; finite so the lane parks
/// between 1 Hz samples instead of polling continuously.
const SLIDE_DURATION: Duration = Duration::from_millis(120);

/// Discrete eased steps across [`SLIDE_DURATION`] (25 FPS instantaneous while
/// sliding, 0 FPS for the remaining 880 ms of each second).
const SLIDE_STEPS: u32 = 3;

const CURVE_STEPS: usize = 8;
const EDGE_WIDTH: f32 = 2.0;

pub(super) fn live_chart<'a>(
    chart: EnzAreaChart,
    history: &[GraphPointData],
    epoch: Instant,
    live: bool,
) -> Element<'a, Message> {
    let sampled_at = history.last().map_or(epoch, |point| epoch + point.at);
    let window_secs = crate::model::HISTORY_WINDOW.as_secs_f64();
    let chart = chart
        .curve(ChartCurve::Smooth)
        .x_domain(DomainPolicy::Fixed(-window_secs, 0.0));
    if !live {
        return chart.into_element();
    }

    let semantics = chart.semantics();
    let width = chart.width_length();
    let height = chart.height_length();
    let canvas: Element<'a, Message> = ViewportGate::new(Element::new(PacedLiveChart {
        chart,
        window_secs,
        sampled_at,
    }))
    .into();

    let ring = enzui_theme::text_defaults::focus_ring_width();
    let outer_width = match width {
        Length::Fixed(value) => Length::Fixed(value + 2.0 * ring),
        other => other,
    };
    let outer_height = match height {
        Length::Fixed(value) => Length::Fixed(value + 2.0 * ring),
        other => other,
    };
    focus_button_maybe::<Message, iced::Theme, Renderer>(canvas, None)
        .focusable_without_activation(true)
        .padding(ring)
        .width(outer_width)
        .height(outer_height)
        .semantics(semantics)
        .style_focus(move |theme, status| {
            let tokens = enzui_widgets::theme_lookup::resolve(theme, AreaChartTokens::from_palette);
            let mut style = iced::widget::button::Style {
                background: None,
                text_color: iced::widget::button::Style::default().text_color,
                border: iced::Border::default(),
                ..Default::default()
            };
            if status == FocusStatus::Focused {
                style.border = iced::Border {
                    color: tokens.focus_ring,
                    width: ring,
                    radius: 0.0.into(),
                };
            }
            style
        })
        .into()
}

struct PacedLiveChart {
    chart: EnzAreaChart,
    window_secs: f64,
    sampled_at: Instant,
}

struct State {
    node: NodeId,
    chrome: canvas::Cache,
    chrome_key: RefCell<Option<AreaChartKey>>,
    areas: canvas::Cache,
    areas_for: RefCell<Option<(AreaChartKey, Instant, bool)>>,
    recorded: Cell<Option<Instant>>,
    published: Option<Instant>,
    slide_started: Option<Instant>,
    slide_step_px: f32,
    generation: u64,
    frame_at: Option<Instant>,
    reduced: Cell<bool>,
    plot_width: Cell<f32>,
}

impl PacedLiveChart {
    fn has_curve(&self) -> bool {
        self.chart
            .series()
            .iter()
            .any(|series| series.points.len() > 1)
    }

    fn latest_interval_secs(&self) -> f64 {
        self.chart
            .series()
            .iter()
            .filter_map(|series| {
                let n = series.points.len();
                (n >= 2).then(|| series.points[n - 1].x - series.points[n - 2].x)
            })
            .filter(|interval| interval.is_finite() && *interval > 0.0)
            .fold(None, |shortest: Option<f64>, interval| {
                Some(shortest.map_or(interval, |current| current.min(interval)))
            })
            .unwrap_or(1.0)
            .clamp(0.1, 5.0)
    }

    fn step_px(&self, plot_width: f32) -> f32 {
        if !plot_width.is_finite() || plot_width <= 0.0 || self.window_secs <= 0.0 {
            return 0.0;
        }
        ((f64::from(plot_width) / self.window_secs) * self.latest_interval_secs()) as f32
    }

    fn smoothed_series(&self, slides: bool) -> Vec<Series> {
        let interval = if slides {
            self.latest_interval_secs()
        } else {
            0.0
        };
        let full_window_threshold = -self.window_secs + interval * 1.5;
        self.chart
            .series()
            .iter()
            .map(|series| {
                let mut points: Vec<(f64, f64)> = series
                    .points
                    .iter()
                    .map(|point| (point.x, point.y))
                    .collect();
                if slides
                    && let Some(&(first_x, first_y)) = points.first()
                    && first_x <= full_window_threshold
                {
                    // Anchor one interval past the left edge so the +step_px start of a
                    // slide never exposes an empty margin on a full window.
                    points.insert(0, (first_x - interval, first_y));
                }
                Series::from_points(series.id, smooth_spline(&points, CURVE_STEPS))
            })
            .collect()
    }
}

fn ease_slide(u: f32) -> f32 {
    let clamped = u.clamp(0.0, 1.0);
    let quad_out = 1.0 - (1.0 - clamped) * (1.0 - clamped);
    0.5 * clamped + 0.5 * quad_out
}

fn slide_offset(started_at: Instant, step_px: f32, now: Instant) -> f32 {
    if !step_px.is_finite() || step_px < 1.0 {
        return 0.0;
    }
    let elapsed = now.saturating_duration_since(started_at);
    if elapsed >= SLIDE_DURATION {
        return 0.0;
    }
    let frac = elapsed.as_secs_f64() / SLIDE_DURATION.as_secs_f64();
    let step_index = (frac * f64::from(SLIDE_STEPS)).floor() as u32;
    let progress = ease_slide(step_index as f32 / SLIDE_STEPS as f32);
    step_px * (1.0 - progress)
}

fn build_slide_animation(
    node: NodeId,
    started_at: Instant,
    step_px: f32,
    generation: u64,
) -> Option<TrackAnimation> {
    if !step_px.is_finite() || step_px < 1.0 {
        return None;
    }
    let track_at = |x: f32| Track {
        translation: Vector::new(x, 0.0),
        ..Track::identity(node)
    };
    let mut keyframes = Vec::with_capacity((SLIDE_STEPS as usize) * 2 + 2);
    let mut held = track_at(step_px);
    keyframes.push((0.0, held));
    for step in 1..SLIDE_STEPS {
        let at = step as f32 / SLIDE_STEPS as f32;
        let hold_before = (at - f32::EPSILON.max(at * 1e-6)).max(0.0);
        keyframes.push((hold_before, held));
        let next = track_at(step_px * (1.0 - ease_slide(at)));
        keyframes.push((at, next));
        held = next;
    }
    keyframes.push((1.0 - 1e-5, held));
    keyframes.push((1.0, track_at(0.0)));
    Some(TrackAnimation {
        node,
        start: started_at,
        duration: SLIDE_DURATION,
        keyframes,
        generation,
    })
}

fn area_fill(color: Color, edge: &[Point], baseline: f32) -> canvas::Fill {
    let top = edge.iter().map(|point| point.y).fold(baseline, f32::min);
    if baseline - top < 1.0 {
        return color.into();
    }
    let gradient = canvas::gradient::Linear::new(Point::new(0.0, top), Point::new(0.0, baseline))
        .add_stop(
            0.0,
            Color {
                a: (color.a * 1.6).min(1.0),
                ..color
            },
        )
        .add_stop(
            1.0,
            Color {
                a: color.a * 0.15,
                ..color
            },
        );
    canvas::Fill {
        style: canvas::Style::Gradient(canvas::Gradient::Linear(gradient)),
        ..canvas::Fill::default()
    }
}

fn draw_area_marks(frame: &mut Frame, geom: &PlotGeometry, series: &[Series], key: &AreaChartKey) {
    let raw_baseline = geom.y_scale.map(0.0);
    let baseline = if raw_baseline.is_finite() {
        (raw_baseline as f32).clamp(0.0, geom.inner_h)
    } else {
        geom.inner_h
    };
    let dec_scale = geom.column_scale();
    for (index, run) in series.iter().enumerate() {
        let dec = decimate(run, geom.inner_w.max(0.0) as u32, &dec_scale);
        let mut edge = Vec::with_capacity(dec.points.len());
        for point in &dec.points {
            let x = geom.x_scale.map(point.x);
            let y = geom.y_scale.map(point.y);
            if x.is_finite() && y.is_finite() {
                edge.push(Point::new(x as f32, y as f32));
            }
        }
        let Some(&first) = edge.first() else {
            continue;
        };
        let Some(&last) = edge.last() else {
            continue;
        };
        let edge_color = key.series_edge_color(index);
        let fill_color = key.series_fill_color(index);
        let fill = Path::new(|builder| {
            builder.move_to(Point::new(first.x, baseline));
            for point in &edge {
                builder.line_to(*point);
            }
            builder.line_to(Point::new(last.x, baseline));
            builder.close();
        });
        frame.fill(&fill, area_fill(fill_color, &edge, baseline));

        let outline = Path::new(|builder| {
            builder.move_to(first);
            for point in edge.iter().skip(1) {
                builder.line_to(*point);
            }
        });
        frame.stroke(
            &outline,
            Stroke::default()
                .with_color(edge_color)
                .with_width(EDGE_WIDTH)
                .with_line_cap(LineCap::Round)
                .with_line_join(LineJoin::Round),
        );
    }
}

impl<Message> Widget<Message, iced::Theme, Renderer> for PacedLiveChart {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            node: enzui_widgets::motion::next_scene_node(),
            chrome: canvas::Cache::new(),
            chrome_key: RefCell::new(None),
            areas: canvas::Cache::new(),
            areas_for: RefCell::new(None),
            recorded: Cell::new(None),
            published: None,
            slide_started: None,
            slide_step_px: 0.0,
            generation: 0,
            frame_at: None,
            reduced: Cell::new(false),
            plot_width: Cell::new(0.0),
        })
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, tree: &mut Tree, _renderer: &Renderer, limits: &layout::Limits) {
        tree.size = layout::atomic(limits, Length::Fill, Length::Fill);
    }

    fn frame_interest(&self, tree: &Tree) -> bool {
        let state = tree.state.downcast_ref::<State>();
        if state.reduced.get() || !self.has_curve() {
            return false;
        }
        state.published != Some(self.sampled_at)
            || state.recorded.get() != Some(self.sampled_at)
            || state
                .slide_started
                .is_some_and(|start| Instant::now() < start + SLIDE_DURATION)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        _layout: Layout,
        _cursor: mouse::Cursor,
        _renderer: &Renderer,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let Event::Window(iced::window::Event::RedrawRequested(now)) = event else {
            return;
        };
        let state = tree.state.downcast_mut::<State>();
        state.frame_at = Some(*now);
        if state.reduced.get() || !self.has_curve() {
            state.slide_started = None;
            state.slide_step_px = 0.0;
            state.published = Some(self.sampled_at);
            return;
        }

        if state.published != Some(self.sampled_at) {
            let had_previous = state.published.is_some();
            state.published = Some(self.sampled_at);
            if had_previous {
                let step_px = self.step_px(state.plot_width.get());
                if step_px >= 1.0 {
                    state.generation = state.generation.wrapping_add(1);
                    state.slide_started = Some(*now);
                    state.slide_step_px = step_px;
                } else {
                    state.slide_started = None;
                    state.slide_step_px = 0.0;
                }
            }
        }

        let Some(started_at) = state.slide_started else {
            return;
        };
        if *now >= started_at + SLIDE_DURATION {
            state.slide_started = None;
            state.slide_step_px = 0.0;
            return;
        }
        if state.recorded.get() != Some(self.sampled_at) {
            shell.request_redraw();
        }
        let offset = slide_offset(started_at, state.slide_step_px, *now);
        shell.publish_track(Track {
            translation: Vector::new(offset, 0.0),
            ..Track::identity(state.node)
        });
        if let Some(animation) =
            build_slide_animation(state.node, started_at, state.slide_step_px, state.generation)
        {
            shell.publish_track_animation(animation);
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;

        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();
        let size = bounds.size();
        let reduced = enzui_widgets::theme_lookup::motion(theme).reduced_motion;
        state.reduced.set(reduced);

        let key = self.chart.key_for_size(theme, size);
        let geom = plot_geometry_with(size, key.x_domain(), key.y_domain(), key.axis_layout());
        state.plot_width.set(geom.inner_w);

        if state.chrome_key.borrow().as_ref() != Some(&key) {
            state.chrome.clear();
            *state.chrome_key.borrow_mut() = Some(key.clone());
        }
        let chrome = state.chrome.draw(renderer, size, |frame| {
            let _ = enzui_widgets::area_chart::draw_static(frame, size, &[], key.clone());
        });

        let slides = !reduced && self.has_curve();
        let drawn_for = (key.clone(), self.sampled_at, slides);
        if state.areas_for.borrow().as_ref() != Some(&drawn_for) {
            state.areas.clear();
            *state.areas_for.borrow_mut() = Some(drawn_for);
        }
        let overhang = if slides {
            self.step_px(geom.inner_w) + 4.0
        } else {
            0.0
        };
        let areas = state.areas.draw(
            renderer,
            Size::new(size.width + overhang, size.height),
            |frame| {
                draw_area_marks(frame, &geom, &self.smoothed_series(slides), &key);
            },
        );

        let offset = if slides && let Some(started_at) = state.slide_started {
            let at = state.frame_at.unwrap_or(started_at);
            Vector::new(slide_offset(started_at, state.slide_step_px, at), 0.0)
        } else {
            Vector::ZERO
        };

        renderer.with_translation(Vector::new(bounds.x, bounds.y), |renderer| {
            renderer.draw_geometry(chrome);
        });

        let clip = Rectangle::new(
            Point::new(bounds.x + geom.inner_x, bounds.y - 2.0),
            Size::new(geom.inner_w, geom.inner_h + 4.0),
        );
        let retained = Rectangle::new(
            Point::new(clip.x - overhang, clip.y),
            Size::new(clip.width + 2.0 * overhang, clip.height),
        );
        renderer.with_layer_retained(clip, retained, |renderer| {
            renderer.with_motion(state.node, offset, |renderer| {
                renderer.with_translation(Vector::new(bounds.x, bounds.y), |renderer| {
                    renderer.draw_geometry(areas);
                });
            });
        });
        state.recorded.set(Some(self.sampled_at));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slide_animation_is_finite_and_lands_at_zero() {
        let start = Instant::now();
        let node = NodeId(42);
        let anim = build_slide_animation(node, start, 12.0, 1)
            .expect("visible step must produce a slide animation");

        assert_eq!(anim.duration, SLIDE_DURATION, "duration must stay bounded");
        assert!(
            anim.keyframes.len() <= 16,
            "stepped slide should emit a compact keyframe table"
        );
        assert_eq!(
            anim.keyframes.first().map(|(t, tr)| (*t, tr.translation.x)),
            Some((0.0, 12.0)),
            "slide starts shifted right by one sample interval"
        );
        assert_eq!(
            anim.keyframes.last().map(|(t, tr)| (*t, tr.translation.x)),
            Some((1.0, 0.0)),
            "slide settles at resting zero offset"
        );
        assert!(
            anim.keyframes
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0 && pair[0].1.translation.x >= pair[1].1.translation.x),
            "keyframes must advance monotonically toward zero"
        );
        assert_eq!(
            slide_offset(start, 12.0, start + SLIDE_DURATION),
            0.0,
            "offset must rest at zero once slide duration elapses"
        );
    }

    #[test]
    fn subpixel_step_produces_no_animation() {
        let start = Instant::now();
        assert!(
            build_slide_animation(NodeId(7), start, 0.5, 1).is_none(),
            "sub-pixel steps must not wake the render lane"
        );
        assert_eq!(
            slide_offset(start, 0.5, start),
            0.0,
            "sub-pixel steps must render at zero offset"
        );
    }

    #[test]
    fn left_tail_extension_applies_only_to_full_window() {
        let epoch = Instant::now();
        let short_chart = PacedLiveChart {
            chart: enzui_widgets::area_chart::enz_area_chart("CPU")
                .x_domain(DomainPolicy::Fixed(-72.0, 0.0))
                .push(Series::from_points(
                    enzui_core::chart::SeriesId(0),
                    vec![(-2.0, 10.0), (-1.0, 20.0), (0.0, 30.0)],
                )),
            window_secs: 72.0,
            sampled_at: epoch,
        };
        let short = short_chart.smoothed_series(true);
        assert!(
            short[0].points.first().is_some_and(|p| p.x >= -2.01),
            "partial history must not prepend a synthetic point past its oldest sample"
        );

        let full_points: Vec<(f64, f64)> = (0..=72).map(|i| (f64::from(i) - 72.0, 40.0)).collect();
        let full_chart = PacedLiveChart {
            chart: enzui_widgets::area_chart::enz_area_chart("CPU")
                .x_domain(DomainPolicy::Fixed(-72.0, 0.0))
                .push(Series::from_points(
                    enzui_core::chart::SeriesId(0),
                    full_points,
                )),
            window_secs: 72.0,
            sampled_at: epoch,
        };
        let full = full_chart.smoothed_series(true);
        assert!(
            full[0].points.first().is_some_and(|p| p.x <= -72.9),
            "full window should anchor one interval left to cover the slide start"
        );
    }
}
