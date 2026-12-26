/* The font program of assets/fonts/LoupeCharts.ttf, for HarfBuzz's WebAssembly
 * shaper. Built by make-loupe-charts.py, which defines the constants used here.
 *
 * A chart is an unbroken run of codepoints FIRST..LAST, one per data point; the
 * point's value is its codepoint minus FIRST. The program finds the least and
 * the greatest value of the run and draws each point as one of LEVELS bars
 * (glyphs BAR0..BAR0+LEVELS-1, shortest first), the least value as the shortest
 * bar and the greatest as the tallest. A run whose values are all equal, a
 * single point included, has no range to scale to and gets the middle bar.
 *
 * Any other character ends a chart and is mapped through the font's cmap. Every
 * glyph keeps the font's one advance, so a point always takes one cell.
 */
#define HB_WASM_INTERFACE(ret_t, name) __attribute__((export_name(#name))) ret_t name
#include <hb-wasm-api.h>

static int
is_point (uint32_t u)
{
  return u >= FIRST && u <= LAST;
}

bool_t
shape (void *shape_plan, font_t *font, buffer_t *buffer,
       const feature_t *features, uint32_t num_features)
{
  buffer_contents_t contents = BUFFER_CONTENTS_INIT;
  if (!buffer_copy_contents (buffer, &contents))
    return 0;

  uint32_t i = 0;
  while (i < contents.length)
  {
    if (!is_point (contents.info[i].codepoint))
    {
      contents.info[i].codepoint = font_get_glyph (font, contents.info[i].codepoint, 0);
      i++;
      continue;
    }

    uint32_t min = LAST, max = FIRST, end = i;
    for (; end < contents.length && is_point (contents.info[end].codepoint); end++)
    {
      uint32_t u = contents.info[end].codepoint;
      if (u < min) min = u;
      if (u > max) max = u;
    }

    uint32_t range = max - min;
    for (; i < end; i++)
    {
      uint32_t level = LEVELS / 2;
      if (range)
        level = ((contents.info[i].codepoint - min) * (LEVELS - 1) + range / 2) / range;
      contents.info[i].codepoint = BAR0 + level;
    }
  }

  for (i = 0; i < contents.length; i++)
    contents.pos[i].x_advance = font_get_glyph_h_advance (font, contents.info[i].codepoint);

  bool_t ret = buffer_set_contents (buffer, &contents);
  buffer_contents_free (&contents);
  return ret;
}
