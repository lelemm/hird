//! Use the destination of the picture actually drawn, even while an RDP
//! resize is outstanding. All screen rectangles share the same local units.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn valid(self) -> bool {
        self.w > 0. && self.h > 0. && (self.x + self.w).is_finite() && (self.y + self.h).is_finite()
    }

    /// Keep a moved or resized tile reachable on a smaller pane.
    pub fn clamped(self, area: Self) -> Self {
        if !area.valid() || !self.valid() {
            return self;
        }
        let w = self.w.min(area.w);
        let h = self.h.min(area.h);
        Self {
            x: self.x.clamp(area.x, area.x + (area.w - w)),
            y: self.y.clamp(area.y, area.y + (area.h - h)),
            w,
            h,
        }
    }

    fn intersection(self, other: Self) -> Option<Self> {
        if !self.valid() || !other.valid() {
            return None;
        }
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let result = Self {
            x,
            y,
            w: (self.x + self.w).min(other.x + other.w) - x,
            h: (self.y + self.h).min(other.y + other.h) - y,
        };
        result.valid().then_some(result)
    }

    fn fit(self, [width, height]: [u32; 2]) -> Self {
        let scale = (self.w / width as f32).min(self.h / height as f32);
        let w = scale * width as f32;
        let h = scale * height as f32;
        Self {
            x: self.x + (self.w - w) * 0.5,
            y: self.y + (self.h - h) * 0.5,
            w,
            h,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placement {
    Floating(Rect),
    /// Both rectangles are in unrotated desktop pixels.
    Desktop {
        rect: Rect,
        clip: Option<Rect>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub area: Rect,
    /// Entire picture after zoom, pan, rotation and letterboxing, before clipping.
    pub picture: Rect,
    pub desktop: [u32; 2],
    pub turns: u8,
}

impl Viewport {
    fn project(self, r: Rect) -> Option<Rect> {
        if self.desktop.contains(&0) || !self.picture.valid() || !r.valid() {
            return None;
        }
        let [width, height] = self.desktop.map(|d| d as f32);
        let (x, y, w, h) = (r.x / width, r.y / height, r.w / width, r.h / height);
        let (x, y, w, h) = match self.turns {
            0 => (x, y, w, h),
            1 => (1. - y - h, x, h, w),
            2 => (1. - x - w, 1. - y - h, w, h),
            3 => (y, 1. - x - w, h, w),
            _ => return None,
        };
        let p = self.picture;
        Some(Rect {
            x: p.x + x * p.w,
            y: p.y + y * p.h,
            w: w * p.w,
            h: h * p.h,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mapped {
    /// Draw the entire texture here, then apply the scissor. Clipping must
    /// not change the image scale or move its origin.
    pub dest: Rect,
    pub clip: Rect,
    /// Rotate texture coordinates clockwise by this many quarter turns.
    pub turns: u8,
}

impl Placement {
    pub fn map(self, view: Viewport, mut frame: [u32; 2]) -> Option<Mapped> {
        if frame.contains(&0) {
            return None;
        }
        let (bounds, clip, turns) = match self {
            Self::Floating(rect) => (rect.clamped(view.area), view.area, 0),
            Self::Desktop { rect, clip } => {
                let mut visible = view.area.intersection(view.picture)?;
                if let Some(crop) = clip {
                    visible = visible.intersection(view.project(crop)?)?;
                }
                (view.project(rect)?, visible, view.turns)
            }
        };
        if turns % 2 != 0 {
            frame.swap(0, 1);
        }
        let dest = bounds.fit(frame);
        Some(Mapped {
            dest,
            clip: dest.intersection(clip)?,
            turns,
        })
    }
}
