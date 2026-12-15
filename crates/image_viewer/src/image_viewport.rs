use std::{cell::RefCell, rc::Rc};

use editor::EditorSettingsScrollbarProxy;
use gpui::{
    AnyElement, App, Bounds, Context, DispatchPhase, Element, ElementId, Entity, FocusHandle,
    GlobalElementId, ImageSource, InspectorElementId, InteractiveElement, IntoElement, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PinchEvent, Pixels,
    Point, ScrollDelta, ScrollEvent, Size, Stateful, Style, Styled, Window, checkerboard, div, img,
    point, px, size,
};
use ui::{ScrollAxes, ScrollableHandle, Scrollbars, WithScrollbar, prelude::*};

use crate::{FitToView, ResetZoom, ZoomIn, ZoomOut, ZoomToActualSize};

pub(crate) const MIN_ZOOM: f32 = 0.1;
pub(crate) const MAX_ZOOM: f32 = 20.0;
const ZOOM_STEP: f32 = 1.1;
const SCROLL_LINE_MULTIPLIER: f32 = 20.0;
const BASE_SQUARE_SIZE: f32 = 32.0;

/// Zoom and scroll state of an image shown in a tab, with the element that draws it.
///
/// Items that show an image return their viewport from `act_as_type`, which is how the
/// zoom controls in the toolbar find it.
pub struct ImageViewport {
    focus_handle: FocusHandle,
    zoom_level: f32,
    scroll_handle: ImageScrollHandle,
    last_mouse_position: Option<Point<Pixels>>,
    container_bounds: Option<Bounds<Pixels>>,
    /// The image size at 100% zoom.
    image_size: Option<Size<Pixels>>,
    fit_on_next_layout: bool,
}

/// Shared with the scrollbars, which read and set the scroll position through it.
#[derive(Clone, Default)]
struct ImageScrollHandle(Rc<RefCell<ImageScrollState>>);

#[derive(Clone, Default)]
struct ImageScrollState {
    /// Offset of the image center from the viewport center.
    pan_offset: Point<Pixels>,
    content_size: Size<Pixels>,
    viewport: Bounds<Pixels>,
}

impl ImageScrollState {
    fn max_offset(&self) -> Point<Pixels> {
        point(
            (self.content_size.width - self.viewport.size.width).max(Pixels::ZERO),
            (self.content_size.height - self.viewport.size.height).max(Pixels::ZERO),
        )
    }

    /// An axis on which the image fits stays centered; on any other axis the image
    /// edges may not move inside the viewport.
    fn constrain(&mut self) {
        let max_pan = self.max_offset() / 2.0;
        self.pan_offset = point(
            self.pan_offset.x.clamp(-max_pan.x, max_pan.x),
            self.pan_offset.y.clamp(-max_pan.y, max_pan.y),
        );
    }
}

impl ImageScrollHandle {
    fn pan_offset(&self) -> Point<Pixels> {
        self.0.borrow().pan_offset
    }

    fn set_pan_offset(&self, pan_offset: Point<Pixels>) {
        let mut state = self.0.borrow_mut();
        state.pan_offset = pan_offset;
        state.constrain();
    }

    fn update_layout(&self, content_size: Size<Pixels>, viewport: Option<Bounds<Pixels>>) {
        let mut state = self.0.borrow_mut();
        state.content_size = content_size;
        if let Some(viewport) = viewport {
            state.viewport = viewport;
        }
        state.constrain();
    }
}

impl ScrollableHandle for ImageScrollHandle {
    fn max_offset(&self) -> Point<Pixels> {
        self.0.borrow().max_offset()
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.set_pan_offset(offset + self.max_offset() / 2.0);
    }

    fn offset(&self) -> Point<Pixels> {
        self.pan_offset() - self.max_offset() / 2.0
    }

    fn viewport(&self) -> Bounds<Pixels> {
        self.0.borrow().viewport
    }
}

impl ImageViewport {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            zoom_level: 1.0,
            scroll_handle: ImageScrollHandle::default(),
            last_mouse_position: None,
            container_bounds: None,
            image_size: None,
            fit_on_next_layout: true,
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn zoom_level(&self) -> f32 {
        self.zoom_level
    }

    /// Sets the size of the image at 100% zoom; the zoom and scroll position are kept.
    pub fn set_image_size(&mut self, image_size: Option<Size<Pixels>>, cx: &mut Context<Self>) {
        if self.image_size != image_size {
            self.image_size = image_size;
            self.update_scroll_layout();
            cx.notify();
        }
    }

    /// Fits a large image into the viewport and centers it once the viewport is laid out,
    /// as when an image is first opened.
    pub fn fit_on_next_layout(&mut self, cx: &mut Context<Self>) {
        self.fit_on_next_layout = true;
        cx.notify();
    }

    fn is_dragging(&self) -> bool {
        self.last_mouse_position.is_some()
    }

    fn can_pan(&self) -> bool {
        self.scroll_handle.max_offset() != Point::default()
    }

    fn scaled_image_size(&self) -> Size<Pixels> {
        self.image_size
            .map(|image_size| image_size.map(|length| length * self.zoom_level))
            .unwrap_or_default()
    }

    fn update_scroll_layout(&self) {
        self.scroll_handle
            .update_layout(self.scaled_image_size(), self.container_bounds);
    }

    fn pan_by(&mut self, delta: Point<Pixels>) {
        self.scroll_handle
            .set_pan_offset(self.scroll_handle.pan_offset() + delta);
    }

    pub fn zoom_in(&mut self, _: &ZoomIn, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(self.zoom_level * ZOOM_STEP, None, cx);
    }

    pub fn zoom_out(&mut self, _: &ZoomOut, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(self.zoom_level / ZOOM_STEP, None, cx);
    }

    pub fn reset_zoom(&mut self, _: &ResetZoom, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom_centered(1.0, cx);
    }

    pub fn fit_to_view(&mut self, _: &FitToView, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some((bounds, image_size)) = self.container_bounds.zip(self.image_size) {
            self.set_zoom_centered(compute_fit_to_view_zoom(bounds, image_size), cx);
        }
    }

    fn zoom_to_actual_size(
        &mut self,
        _: &ZoomToActualSize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_zoom_centered(1.0, cx);
    }

    fn set_zoom_centered(&mut self, zoom_level: f32, cx: &mut Context<Self>) {
        self.zoom_level = zoom_level;
        self.update_scroll_layout();
        self.scroll_handle.set_pan_offset(Point::default());
        cx.notify();
    }

    pub(crate) fn set_zoom(
        &mut self,
        new_zoom: f32,
        zoom_center: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let old_zoom = self.zoom_level;
        self.zoom_level = new_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let mut pan_offset = self.scroll_handle.pan_offset();

        if let Some((center, bounds)) = zoom_center.zip(self.container_bounds) {
            let relative_center = point(
                center.x - bounds.origin.x - bounds.size.width / 2.0,
                center.y - bounds.origin.y - bounds.size.height / 2.0,
            );

            let mouse_offset_from_image = relative_center - pan_offset;

            let zoom_ratio = self.zoom_level / old_zoom;

            pan_offset += mouse_offset_from_image * (1.0 - zoom_ratio);
        }

        self.update_scroll_layout();
        self.scroll_handle.set_pan_offset(pan_offset);
        cx.notify();
    }

    fn handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.modifiers.control || event.modifiers.platform {
            let delta: f32 = match event.delta {
                ScrollDelta::Pixels(pixels) => pixels.y.into(),
                ScrollDelta::Lines(lines) => lines.y * SCROLL_LINE_MULTIPLIER,
            };
            let zoom_factor = if delta > 0.0 {
                1.0 + delta.abs() * 0.01
            } else {
                1.0 / (1.0 + delta.abs() * 0.01)
            };
            self.set_zoom(self.zoom_level * zoom_factor, Some(event.position), cx);
        } else {
            let delta = match event.delta {
                ScrollDelta::Pixels(pixels) => pixels,
                ScrollDelta::Lines(lines) => lines.map(|d| px(d * SCROLL_LINE_MULTIPLIER)),
            };
            self.pan_by(delta);
            cx.notify();
        }
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if (event.button == MouseButton::Left || event.button == MouseButton::Middle)
            && self.can_pan()
        {
            self.last_mouse_position = Some(event.position);
            cx.notify();
        }
    }

    fn handle_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_mouse_position = None;
        cx.notify();
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_dragging() {
            if let Some(last_pos) = self.last_mouse_position {
                self.pan_by(event.position - last_pos);
            }
            self.last_mouse_position = Some(event.position);
            cx.notify();
        }
    }

    fn handle_pinch(&mut self, event: &PinchEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let zoom_factor = 1.0 + event.delta;
        self.set_zoom(self.zoom_level * zoom_factor, Some(event.position), cx);
    }

    /// Lays out the viewport for this frame and returns where to draw the image in it.
    fn layout(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) -> Bounds<Pixels> {
        if self.fit_on_next_layout
            && let Some(image_size) = self.image_size
        {
            self.fit_on_next_layout = false;
            self.zoom_level = compute_fit_to_view_zoom(bounds, image_size);
            self.scroll_handle.set_pan_offset(Point::default());
            // Observers such as the zoom label in the toolbar need to see the new zoom, but
            // the frame is being drawn now.
            let viewport = cx.entity();
            cx.defer(move |cx| viewport.update(cx, |_, cx| cx.notify()));
        }
        // The viewport may have been resized since the last frame.
        self.container_bounds = Some(bounds);
        self.update_scroll_layout();

        let scaled_size = self.scaled_image_size();
        let pan_offset = self.scroll_handle.pan_offset();
        Bounds::new(
            point(
                (bounds.size.width - scaled_size.width) / 2.0 + pan_offset.x,
                (bounds.size.height - scaled_size.height) / 2.0 + pan_offset.y,
            ),
            scaled_size,
        )
    }

    /// The element that shows the image of `viewport`. `image_source` is called while the
    /// element is laid out to get the image to draw.
    pub fn render(
        viewport: &Entity<Self>,
        image_source: impl FnOnce(&mut Window, &mut App) -> ImageSource + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<gpui::Div> {
        let this = viewport.read(cx);
        let cursor = if this.is_dragging() {
            gpui::CursorStyle::ClosedHand
        } else if this.can_pan() {
            gpui::CursorStyle::OpenHand
        } else {
            gpui::CursorStyle::Arrow
        };

        div()
            .id(("image-viewport", viewport.entity_id()))
            .track_focus(&this.focus_handle)
            .key_context("ImageViewer")
            .size_full()
            .overflow_hidden()
            .bg(cx.theme().colors().editor_background)
            .cursor(cursor)
            .on_action(listener(viewport, Self::zoom_in))
            .on_action(listener(viewport, Self::zoom_out))
            .on_action(listener(viewport, Self::reset_zoom))
            .on_action(listener(viewport, Self::fit_to_view))
            .on_action(listener(viewport, Self::zoom_to_actual_size))
            .on_scroll(listener(viewport, Self::handle_scroll_wheel))
            .on_pinch(listener(viewport, Self::handle_pinch))
            .on_mouse_down(
                MouseButton::Left,
                listener(viewport, Self::handle_mouse_down),
            )
            .on_mouse_down(
                MouseButton::Middle,
                listener(viewport, Self::handle_mouse_down),
            )
            .on_mouse_up(MouseButton::Left, listener(viewport, Self::handle_mouse_up))
            .on_mouse_up(
                MouseButton::Middle,
                listener(viewport, Self::handle_mouse_up),
            )
            .on_mouse_move(listener(viewport, Self::handle_mouse_move))
            .child(ImageViewportElement {
                viewport: viewport.clone(),
                image_source: Some(Box::new(image_source)),
            })
            .custom_scrollbars(
                Scrollbars::for_settings::<EditorSettingsScrollbarProxy>()
                    .id(("image-viewport-scrollbars", viewport.entity_id()))
                    .show_along(ScrollAxes::Both)
                    .tracked_scroll_handle(&this.scroll_handle)
                    .tracked_entity(viewport.entity_id()),
                window,
                cx,
            )
    }
}

fn listener<E: ?Sized + 'static>(
    viewport: &Entity<ImageViewport>,
    handler: fn(&mut ImageViewport, &E, &mut Window, &mut Context<ImageViewport>),
) -> impl Fn(&E, &mut Window, &mut App) + 'static {
    let viewport = viewport.clone();
    move |event, window, cx| {
        viewport.update(cx, |viewport, cx| handler(viewport, event, window, cx));
    }
}

pub(crate) fn compute_fit_to_view_zoom(
    container_bounds: Bounds<Pixels>,
    image_size: Size<Pixels>,
) -> f32 {
    let scale_x = container_bounds.size.width / image_size.width;
    let scale_y = container_bounds.size.height / image_size.height;
    scale_x.min(scale_y).min(1.0)
}

struct ImageViewportElement {
    viewport: Entity<ImageViewport>,
    image_source: Option<Box<dyn FnOnce(&mut Window, &mut App) -> ImageSource>>,
}

impl Element for ImageViewportElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<(AnyElement, bool)>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (
            window.request_layout(
                Style {
                    size: size(relative(1.).into(), relative(1.).into()),
                    ..Default::default()
                },
                [],
                cx,
            ),
            (),
        )
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let image_source = self.image_source.take()?;
        let (image_bounds, zoom_level, is_dragging) = self.viewport.update(cx, |viewport, cx| {
            (
                viewport.layout(bounds, cx),
                viewport.zoom_level,
                viewport.is_dragging(),
            )
        });
        let image_source = image_source(window, cx);
        let colors = cx.theme().colors();

        let mut image_content = div()
            .relative()
            .size_full()
            .child(
                div()
                    .absolute()
                    .left(image_bounds.origin.x)
                    .top(image_bounds.origin.y)
                    .w(image_bounds.size.width)
                    .h(image_bounds.size.height)
                    .child(
                        div()
                            .size_full()
                            .absolute()
                            .top_0()
                            .left_0()
                            .child(div().size_full().bg(checkerboard(
                                colors.panel_background,
                                BASE_SQUARE_SIZE * zoom_level,
                            )))
                            .border_1()
                            .border_color(colors.border),
                    )
                    .child(
                        img(image_source)
                            .id(("image-viewer-image", self.viewport.entity_id()))
                            .size_full(),
                    ),
            )
            .into_any_element();

        image_content.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
        Some((image_content, is_dragging))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some((mut element, is_dragging)) = prepaint.take() else {
            return;
        };

        if is_dragging {
            let viewport = self.viewport.downgrade();
            window.on_mouse_event(move |_event: &MouseUpEvent, phase, _window, cx| {
                if phase == DispatchPhase::Bubble
                    && let Some(viewport) = viewport.upgrade()
                {
                    viewport.update(cx, |viewport, cx| {
                        viewport.last_mouse_position = None;
                        cx.notify();
                    });
                }
            });
        }

        element.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn viewport_with_layout(
        image_size: Size<Pixels>,
        viewport_size: Size<Pixels>,
        cx: &mut TestAppContext,
    ) -> Entity<ImageViewport> {
        cx.new(|cx| {
            let mut viewport = ImageViewport::new(cx);
            viewport.image_size = Some(image_size);
            viewport.container_bounds = Some(Bounds::new(Point::default(), viewport_size));
            viewport.fit_on_next_layout = false;
            viewport.update_scroll_layout();
            viewport
        })
    }

    fn pan_offset(viewport: &Entity<ImageViewport>, cx: &TestAppContext) -> Point<Pixels> {
        cx.read(|cx| viewport.read(cx).scroll_handle.pan_offset())
    }

    #[gpui::test]
    fn test_image_that_fits_cannot_be_panned(cx: &mut TestAppContext) {
        let viewport = viewport_with_layout(size(px(100.), px(50.)), size(px(400.), px(300.)), cx);

        viewport.update(cx, |viewport, _cx| {
            assert!(!viewport.can_pan());
            viewport.pan_by(point(px(50.), px(-50.)));
        });
        assert_eq!(pan_offset(&viewport, cx), Point::default());
    }

    #[gpui::test]
    fn test_pan_stops_at_image_edges_per_axis(cx: &mut TestAppContext) {
        let viewport =
            viewport_with_layout(size(px(1000.), px(200.)), size(px(400.), px(300.)), cx);

        viewport.update(cx, |viewport, _cx| {
            assert!(viewport.can_pan());
            viewport.pan_by(point(px(1000.), px(100.)));
        });
        assert_eq!(
            pan_offset(&viewport, cx),
            point(px(300.), px(0.)),
            "the left image edge should stop at the viewport edge, the fitting axis stays centered"
        );
        let scroll_offset = cx.read(|cx| viewport.read(cx).scroll_handle.offset());
        assert_eq!(scroll_offset, point(px(0.), px(0.)));

        viewport.update(cx, |viewport, _cx| {
            viewport.pan_by(point(px(-5000.), px(0.)));
        });
        assert_eq!(pan_offset(&viewport, cx), point(px(-300.), px(0.)));
        let scroll_offset = cx.read(|cx| viewport.read(cx).scroll_handle.offset());
        assert_eq!(scroll_offset, point(px(-600.), px(0.)));
    }

    #[gpui::test]
    fn test_scrollbar_offset_moves_image_within_bounds(cx: &mut TestAppContext) {
        let viewport =
            viewport_with_layout(size(px(1000.), px(1000.)), size(px(400.), px(400.)), cx);

        cx.read(|cx| {
            let scroll_handle = &viewport.read(cx).scroll_handle;
            assert_eq!(scroll_handle.max_offset(), point(px(600.), px(600.)));
            scroll_handle.set_offset(point(px(-150.), px(-900.)));
        });
        assert_eq!(pan_offset(&viewport, cx), point(px(150.), px(-300.)));
    }

    #[gpui::test]
    fn test_zooming_out_recenters_image(cx: &mut TestAppContext) {
        let viewport =
            viewport_with_layout(size(px(1000.), px(1000.)), size(px(400.), px(400.)), cx);

        viewport.update(cx, |viewport, cx| {
            viewport.pan_by(point(px(300.), px(300.)));
            viewport.set_zoom(0.3, None, cx);
            assert!(!viewport.can_pan());
        });
        assert_eq!(pan_offset(&viewport, cx), Point::default());
    }

    #[gpui::test]
    fn test_resizing_viewport_reconstrains_pan(cx: &mut TestAppContext) {
        let viewport =
            viewport_with_layout(size(px(1000.), px(1000.)), size(px(400.), px(400.)), cx);

        viewport.update(cx, |viewport, cx| {
            viewport.pan_by(point(px(300.), px(0.)));
            viewport.layout(Bounds::new(Point::default(), size(px(800.), px(400.))), cx);
        });
        assert_eq!(pan_offset(&viewport, cx), point(px(100.), px(0.)));
    }

    #[gpui::test]
    fn test_large_image_is_fitted_and_centered_on_first_layout(cx: &mut TestAppContext) {
        let viewport = cx.new(|cx| {
            let mut viewport = ImageViewport::new(cx);
            viewport.image_size = Some(size(px(800.), px(400.)));
            viewport
        });

        let image_bounds = viewport.update(cx, |viewport, cx| {
            viewport.layout(Bounds::new(Point::default(), size(px(400.), px(400.))), cx)
        });
        assert_eq!(cx.read(|cx| viewport.read(cx).zoom_level()), 0.5);
        assert_eq!(
            image_bounds,
            Bounds::new(point(px(0.), px(100.)), size(px(400.), px(200.)))
        );
    }

    #[gpui::test]
    fn test_changing_image_size_keeps_zoom_and_constrains_pan(cx: &mut TestAppContext) {
        let viewport =
            viewport_with_layout(size(px(1000.), px(1000.)), size(px(400.), px(400.)), cx);

        viewport.update(cx, |viewport, cx| {
            viewport.pan_by(point(px(300.), px(300.)));
            viewport.set_image_size(Some(size(px(600.), px(1000.))), cx);
            assert_eq!(viewport.zoom_level(), 1.0);
        });
        assert_eq!(pan_offset(&viewport, cx), point(px(100.), px(300.)));
    }
}
