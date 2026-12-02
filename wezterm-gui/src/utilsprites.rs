use super::glyphcache::GlyphCache;
use ::window::bitmaps::atlas::{OutOfTextureSpace, Sprite};
use ::window::bitmaps::{BitmapImage, Image};
use ::window::color::SrgbaPixel;
use ::window::{Point, Rect, Size};
use anyhow::Context;
use config::DimensionContext;
use std::rc::Rc;
use wezterm_font::units::*;
use wezterm_font::{FontConfiguration, FontMetrics};

#[derive(Copy, Clone, Debug)]
pub struct RenderMetrics {
    pub descender: PixelLength,
    pub descender_row: IntPixelLength,
    pub descender_plus_two: IntPixelLength,
    pub underline_height: IntPixelLength,
    pub strike_row: IntPixelLength,
    pub cell_size: Size,
}

impl RenderMetrics {
    pub fn with_font_metrics(metrics: &FontMetrics) -> Self {
        let (cell_height, cell_width) = (
            metrics.cell_height.get().ceil() as usize,
            metrics.cell_width.get().ceil() as usize,
        );

        let underline_height = metrics.underline_thickness.get().round().max(1.) as isize;

        let descender_row =
            (cell_height as f64 + (metrics.descender - metrics.underline_position).get()) as isize;
        let descender_plus_two =
            (2 * underline_height + descender_row).min(cell_height as isize - underline_height);
        let strike_row = descender_row / 2;

        Self {
            descender: metrics.descender,
            descender_row,
            descender_plus_two,
            strike_row,
            cell_size: Size::new(cell_width as isize, cell_height as isize),
            underline_height,
        }
    }

    pub fn scale_line_height(&self, line_height: f64) -> Self {
        let size = euclid::size2(
            self.cell_size.width,
            (self.cell_size.height as f64 * line_height) as isize,
        );

        let adjust = (((self.descender_row as f64 * line_height) - self.descender_row as f64) / 2.0)
            as isize;
        Self {
            descender: self.descender - PixelLength::new(adjust as f64),
            descender_row: self.descender_row - adjust,
            descender_plus_two: self.descender_plus_two - adjust,
            underline_height: self.underline_height,
            strike_row: self.strike_row,
            cell_size: size,
        }
    }

    pub fn scale_cell_width(&self, scale: f64) -> Self {
        let mut scaled = self.clone();
        scaled.cell_size.width = (self.cell_size.width as f64 * scale) as isize;
        scaled
    }

    pub fn new(fonts: &Rc<FontConfiguration>) -> anyhow::Result<Self> {
        let metrics = fonts
            .default_font_metrics()
            .context("failed to get font metrics!?")?;

        let line_height = fonts.config().line_height;
        let cell_width = fonts.config().cell_width;

        let (cell_height, cell_width) = (
            (metrics.cell_height.get() * line_height).ceil() as usize,
            (metrics.cell_width.get() * cell_width).ceil() as usize,
        );

        // When line_height != 1.0, we want to adjust the baseline position
        // such that we are horizontally centered.
        let line_height_y_adjust = (cell_height as f64 - metrics.cell_height.get().ceil()) / 2.;

        let config = fonts.config();
        let underline_height = match &config.underline_thickness {
            None => metrics.underline_thickness.get().round().max(1.) as isize,
            Some(d) => d
                .evaluate_as_pixels(DimensionContext {
                    dpi: fonts.get_dpi() as f32,
                    pixel_max: metrics.underline_thickness.get() as f32,
                    pixel_cell: cell_height as f32,
                })
                .max(1.) as isize,
        };

        let underline_position = match &config.underline_position {
            None => metrics.underline_position.get(),
            Some(d) => d.evaluate_as_pixels(DimensionContext {
                dpi: fonts.get_dpi() as f32,
                pixel_max: metrics.underline_position.get() as f32,
                pixel_cell: cell_height as f32,
            }) as f64,
        };

        let descender_row = (cell_height as f64 + (metrics.descender.get() - underline_position)
            - line_height_y_adjust) as isize;
        let descender_plus_two =
            (2 * underline_height + descender_row).min(cell_height as isize - underline_height);
        let strike_row = match &config.strikethrough_position {
            None => {
                ((cell_height as f64 + (metrics.descender.get() - underline_position)) / 2.)
                    as isize
            }
            Some(d) => d
                .evaluate_as_pixels(DimensionContext {
                    dpi: fonts.get_dpi() as f32,
                    pixel_max: descender_row as f32 / 2.,
                    pixel_cell: cell_height as f32,
                })
                .round() as isize,
        };

        Ok(Self {
            descender: metrics.descender - PixelLength::new(line_height_y_adjust),
            descender_row,
            descender_plus_two,
            strike_row,
            cell_size: Size::new(cell_width as isize, cell_height as isize),
            underline_height,
        })
    }
}

pub struct UtilSprites {
    pub white_space: Sprite,
    pub filled_box: Sprite,
    /// A white antialiased disc, a dot of the pop panels' dot screen. Its
    /// image is `dot_size` pixels square and is drawn at that size.
    pub dot: Sprite,
    pub dot_size: usize,
}

impl UtilSprites {
    pub fn new(
        glyph_cache: &mut GlyphCache,
        metrics: &RenderMetrics,
        dpi: usize,
    ) -> Result<Self, OutOfTextureSpace> {
        let mut buffer = Image::new(
            metrics.cell_size.width as usize,
            metrics.cell_size.height as usize,
        );

        let black = SrgbaPixel::rgba(0, 0, 0, 0);
        let white = SrgbaPixel::rgba(0xff, 0xff, 0xff, 0xff);

        let cell_rect = Rect::new(Point::new(0, 0), metrics.cell_size);

        buffer.clear_rect(cell_rect, white);
        let filled_box = glyph_cache.atlas.allocate(&buffer)?;

        buffer.clear_rect(cell_rect, black);
        let white_space = glyph_cache.atlas.allocate(&buffer)?;

        let dot_image = dot_image(crate::panels::pt_to_px(crate::panels::DOT_RADIUS_PT, dpi));
        let dot_size = dot_image.image_dimensions().0;
        let dot = glyph_cache.atlas.allocate(&dot_image)?;

        Ok(Self {
            white_space,
            filled_box,
            dot,
            dot_size,
        })
    }
}

/// A white disc of `radius` pixels, antialiased, centered in a square image
/// one pixel wider than the disc on each side. Each pixel's alpha is the
/// share of it the disc covers, estimated from its center's distance to the
/// disc's edge; color is premultiplied, as the atlas holds it.
fn dot_image(radius: f32) -> Image {
    let size = (2. * radius).ceil() as usize + 2;
    let center = size as f32 / 2.;
    let mut image = Image::new(size, size);
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 + 0.5 - center;
            let dy = y as f32 + 0.5 - center;
            let coverage = (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0., 1.);
            let a = (coverage * 255.).round() as u8;
            *image.pixel_mut(x, y) = SrgbaPixel::rgba(a, a, a, a).as_srgba32();
        }
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dot_is_a_disc_of_its_radius() {
        // 1.5 points at 144 dots per inch is 3 pixels.
        let image = dot_image(crate::panels::pt_to_px(crate::panels::DOT_RADIUS_PT, 144));
        assert_eq!(image.image_dimensions(), (8, 8));
        let alpha = |x: usize, y: usize| SrgbaPixel::with_srgba_u32(*image.pixel(x, y)).as_rgba().3;
        assert_eq!(alpha(3, 3), 255);
        assert_eq!(alpha(0, 0), 0);
        assert_eq!(alpha(0, 3), 0);
        // The covered area is close to the disc's area.
        let total: f32 = (0..8)
            .flat_map(|y| (0..8).map(move |x| (x, y)))
            .map(|(x, y)| alpha(x, y) as f32 / 255.)
            .sum();
        assert!((total - std::f32::consts::PI * 9.).abs() < 1.0, "{}", total);
    }
}
