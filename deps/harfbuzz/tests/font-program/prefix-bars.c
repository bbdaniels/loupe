/* A font program for HarfBuzz's WebAssembly shaper.
 *
 * For each decimal digit in the run it emits the glyph bar<k>, where k is the
 * running sum of the digits so far, modulo 10, and sets the glyph's advance
 * to 100 * (digit + 1) font units, scaled to the font's current scale. Any other character is mapped through the
 * font's cmap with its default advance. A running sum over the whole run is
 * arithmetic that GSUB and GPOS lookups cannot express in general.
 *
 * Glyph order of the font (make-font.py): .notdef, space, zero..nine
 * (ids 2..11), bar0..bar9 (ids 12..21).
 */
#define HB_WASM_INTERFACE(ret_t, name) __attribute__((export_name(#name))) ret_t name
#include <hb-wasm-api.h>

#define BAR0 12

bool_t
shape (void *shape_plan, font_t *font, buffer_t *buffer,
       const feature_t *features, uint32_t num_features)
{
  buffer_contents_t contents = BUFFER_CONTENTS_INIT;
  if (!buffer_copy_contents (buffer, &contents))
    return 0;

  /* Advances are returned in the font's scale, not in font units. */
  int32_t x_scale, y_scale;
  font_get_scale (font, &x_scale, &y_scale);
  int64_t upem = face_get_upem (font_get_face (font));

  uint32_t sum = 0;
  for (uint32_t i = 0; i < contents.length; i++)
  {
    uint32_t u = contents.info[i].codepoint;
    if (u >= '0' && u <= '9')
    {
      uint32_t d = u - '0';
      sum += d;
      contents.info[i].codepoint = BAR0 + sum % 10;
      contents.pos[i].x_advance = (int32_t) (100 * (int64_t) (d + 1) * x_scale / upem);
    }
    else
    {
      contents.info[i].codepoint = font_get_glyph (font, u, 0);
      contents.pos[i].x_advance = font_get_glyph_h_advance (font, contents.info[i].codepoint);
    }
  }

  bool_t ret = buffer_set_contents (buffer, &contents);
  buffer_contents_free (&contents);
  return ret;
}
