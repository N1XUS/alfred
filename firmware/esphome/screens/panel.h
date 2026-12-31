// What the touch panel shows, as Alfred sent it (crates/alfred/src/integrations/esphome/panel.rs),
// and how: every screen is a grid of blocks (4 × 6 cells), made here when a layout arrives.
#pragma once
#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <map>
#include <string>
#include <vector>
#include "esphome/components/lvgl/lvgl_esphome.h"
#include "orb.h"

namespace alfred {

constexpr int SLOTS = 48;     // devices
constexpr int PAGES = 3;      // of the room; one more is the resting screen
constexpr int REST = PAGES;
constexpr int COLUMNS = 4, ROWS = 6, EDGE = 6, GAP = 6;
constexpr int GRID = 292;     // the blocks; below them the pages' dots and the settings button
constexpr float UNKNOWN = -200.0f;  // a temperature below this is not known
constexpr uint32_t ACCENT = 0xB4532A, CARD = 0x2A2623, GREY = 0x4A433E, PALE = 0xB5ABA2, WHITE = 0xFFFFFF, CURVE = 0xF0997B;

enum State { OFF = 0, ON = 1, UNAVAILABLE = 2, RUN = 3, WAITING = 4 };
enum Unit { NONE = 0, PERCENT = 1, DEGREES = 2 };
enum When { NEVER = 0, UNTIL = 1, FROM = 2 };

struct Tile {
  std::string icon, name;
  int state = OFF, unit = NONE;
  float value = 0, low = 0, high = 100, step = 1, now = -999;
};

struct Block {
  int page = 0;
  // t: device button, s: slider, c: clock, w: weather, d: days, g: temperature curve,
  // r: room temperature, m: microphone
  char kind = 't';
  int x = 0, y = 0, w = 1, h = 1, slot = -1;
  lv_obj_t *box = nullptr, *icon = nullptr, *title = nullptr, *text = nullptr, *fill = nullptr, *extra = nullptr;
  std::vector<lv_obj_t *> days;  // four labels a day

  int width() const { return cell(x + w, 240) - cell(x, 240) - GAP; }
  int height() const { return row(y + h) - row(y) - GAP; }
  int left() const { return cell(x, 240); }
  int top() const { return row(y); }
  static int cell(int n, int size) { return EDGE + n * (size - 2 * EDGE + GAP) / COLUMNS; }
  static int row(int n) { return EDGE + n * (GRID - 2 * EDGE + GAP) / ROWS; }
  bool upright() const { return h > w; }  // a slider that goes up and down
};

struct Weather {
  std::string sky, temperature, next, at;
  int when = NEVER;
  struct Day { int weekday; std::string sky, high, low; };
  std::vector<Day> days;
};

struct Curve {
  std::vector<float> points;  // degrees, UNKNOWN: a gap
  int at = 0;                 // the point that is now; later ones are the plan
  std::string now, next, next_at, from, to;
};

struct Words {
  std::string on, off, open, closed, unavailable, scene, until, from, days, sky;
};

struct Fonts {
  const lv_font_t *text, *small, *title, *middle, *value, *clock, *icon, *small_icon, *big_icon;
};

inline std::vector<std::string> split(const std::string &s, char by) {
  std::vector<std::string> out;
  if (s.empty()) return out;
  size_t from = 0;
  for (size_t to; (to = s.find(by, from)) != std::string::npos; from = to + 1) out.push_back(s.substr(from, to - from));
  out.push_back(s.substr(from));
  return out;
}

/// What stands before the tenths, from `texts/`.
inline char decimal = '.';

inline std::string number(float v, int unit) {
  char b[16];
  bool whole = std::fabs(v - std::round(v)) < 0.05f;
  snprintf(b, sizeof(b), whole ? "%.0f" : "%.1f", v);
  if (char *point = strchr(b, '.')) *point = decimal;
  return std::string(b) + (unit == DEGREES ? "°" : unit == PERCENT ? " %" : "");
}

/// Percent to the level of the sound chip: 100 is the recording as it is, 0 silence, and equal
/// steps sound equal (40 dB in between; the chip counts half decibels, 191 of 255 is 0 dB).
inline float loudness(float percent) {
  return percent <= 0 ? 0.0f : (191.0f - 0.8f * (100.0f - percent)) / 255.0f;
}

/// The board's own settings move in steps of five.
inline int fives(float v) { return (int) std::round(v / 5) * 5; }
inline std::string percent(float v) { return number(fives(v), PERCENT); }

inline float snap(const Tile &t, float v) {
  float step = t.step > 0 ? t.step : 1;
  return std::min(t.high, std::max(t.low, std::round(v / step) * step));
}

// Material Symbols
inline const char *symbol(const std::string &icon) {
  if (icon == "light") return "\U0000e0f0";
  if (icon == "climate") return "\U0000f076";
  if (icon == "fan") return "\U0000f168";
  if (icon == "cover") return "\U0000e286";
  if (icon == "scene") return "\U0000e65f";
  if (icon == "media") return "\U0000e050";
  return "\U0000e8ac";
}

inline const char *sky_symbol(const std::string &sky) {
  if (sky == "sunny") return "\U0000e81a";
  if (sky == "clear-night") return "\U0000f159";
  if (sky == "partlycloudy") return "\U0000f172";
  if (sky == "fog") return "\U0000e818";
  if (sky == "rainy" || sky == "pouring") return "\U0000f176";
  if (sky == "snowy" || sky == "snowy-rainy") return "\U0000e2cd";
  if (sky == "hail") return "\U0000f67f";
  if (sky == "lightning" || sky == "lightning-rainy") return "\U0000ebdb";
  if (sky == "windy" || sky == "windy-variant") return "\U0000efd8";
  return "\U0000f15c";
}

inline void show(lv_obj_t *o, bool on) {
  if (o == nullptr || lv_obj_has_flag(o, LV_OBJ_FLAG_HIDDEN) != on) return;
  if (on) lv_obj_remove_flag(o, LV_OBJ_FLAG_HIDDEN); else lv_obj_add_flag(o, LV_OBJ_FLAG_HIDDEN);
}

// Nothing is drawn again unless it changed.
inline void write(lv_obj_t *label, const std::string &s) {
  if (label != nullptr && s != lv_label_get_text(label)) lv_label_set_text(label, s.c_str());
}

/// The conversation on the screen.
struct Voice {
  std::atomic<bool> shown{false};  // the ring moves
  int look = -1;                   // alfred::Orb::Look; -1: words only
  bool answered = false;           // this request has its answer
  Tile about;                      // the device a command was about
  float before = UNKNOWN;          // its number before that
};
inline Voice voice;
inline Orb orb;

/// How loud 16-bit sound is, 0 to 1, next to the loudest of the last seconds: microphones differ.
inline float loud(const std::vector<uint8_t> &sound) {
  static float loudest = 0;
  const auto *s = reinterpret_cast<const int16_t *>(sound.data());
  const size_t n = sound.size() / 2;
  if (n == 0) return 0;
  float sum = 0;
  for (size_t i = 0; i < n; i++) sum += (float) s[i] * s[i];
  const float level = std::sqrt(sum / n);
  loudest = std::max({level, loudest * 0.985f, 150.0f});
  return level / loudest;
}

struct Panel {
  int rev = 0, count = 0, page = 0;
  int dim_after = 60, dim_level = 6, off_after = 0;  // seconds, percent, seconds (0: never)
  bool dimmed = false, dark = false;
  int present = -1;      // someone in the room: 1 yes, 0 no, -1 not known
  int open = -1;         // the device whose own page is shown
  float edited = 0;      // the value being set there
  bool editing = false;  // the finger decides, not the news from Alfred
  Tile tiles[SLOTS];

  std::string layout, room, temperature, clock = "--:--";
  std::vector<Block> blocks;
  lv_obj_t *screens[PAGES + 1] = {}, *dots[PAGES] = {};
  Weather weather;
  Curve curve;
  Words words;
  Fonts fonts;

  // A slider under the finger, and for a moment after: its device still reports values on the way.
  int held = -1;
  float held_value = 0;
  bool dragging = false;
  uint32_t held_until = 0;

  void (*on_tap)(int slot) = nullptr;
  void (*on_open)(int slot) = nullptr;
  void (*on_set)(int slot, float value) = nullptr;
  void (*on_talk)() = nullptr;
  void (*on_leave)() = nullptr;  // from the resting screen to the room

  const Tile *at(int slot) const { return slot >= 0 && slot < count && slot < SLOTS ? &tiles[slot] : nullptr; }
  const Tile *opened() const { return at(open); }

  int pages() const {
    int n = 1;
    for (auto &b : blocks) if (b.page < PAGES) n = std::max(n, b.page + 1);
    return n;
  }
  // Something to use on the resting screen, so touching it stays there.
  bool rest_has_controls() const {
    return std::any_of(blocks.begin(), blocks.end(), [](const Block &b) { return b.page == REST && (b.kind == 't' || b.kind == 's' || b.kind == 'm'); });
  }

  void turn(int by) {
    page = std::min(pages() - 1, std::max(0, page + by));
    draw();
  }

  static lv_obj_t *label(lv_obj_t *in, const lv_font_t *font, uint32_t color) {
    lv_obj_t *l = lv_label_create(in);
    lv_label_set_text(l, "");
    lv_obj_set_style_text_font(l, font, LV_PART_MAIN);
    lv_obj_set_style_text_color(l, lv_color_hex(color), LV_PART_MAIN);
    return l;
  }
  static void cut(lv_obj_t *l, int width, const lv_font_t *font, int lines = 1) {
    lv_label_set_long_mode(l, LV_LABEL_LONG_DOT);
    lv_obj_set_size(l, width, lines * lv_font_get_line_height(font));
  }
  static lv_obj_t *plain(lv_obj_t *in, int x, int y, int w, int h) {
    lv_obj_t *o = lv_obj_create(in);
    lv_obj_remove_style_all(o);
    lv_obj_set_pos(o, x, y);
    lv_obj_set_size(o, w, h);
    lv_obj_remove_flag(o, LV_OBJ_FLAG_SCROLLABLE);
    return o;
  }

  // "page kind x,y,w,h,slot;…", for example "0t0,1,2,2,0;3c0,0,4,2,-1"
  void set_layout(const std::string &s, lv_obj_t *room_box, lv_obj_t *rest_box) {
    if (s == layout && screens[0] != nullptr) return;
    layout = s;
    page = 0;
    held = -1;
    dragging = false;
    blocks.clear();
    lv_obj_clean(room_box);
    lv_obj_clean(rest_box);
    for (auto &one : split(s, ';')) {
      Block b;
      if (sscanf(one.c_str(), "%d%c%d,%d,%d,%d,%d", &b.page, &b.kind, &b.x, &b.y, &b.w, &b.h, &b.slot) != 7) continue;
      if (b.page < 0 || b.page > REST || b.x < 0 || b.y < 0 || b.w < 1 || b.h < 1 || b.x + b.w > COLUMNS || b.y + b.h > ROWS) continue;
      blocks.push_back(b);
    }
    for (int i = 0; i <= REST; i++) {
      screens[i] = plain(i == REST ? rest_box : room_box, 0, 0, 240, 320);
      lv_obj_remove_flag(screens[i], LV_OBJ_FLAG_CLICKABLE);
    }
    for (int i = 0, n = pages(); i < PAGES; i++) {  // which page this is, below the blocks
      dots[i] = plain(room_box, 120 - n * 5 + i * 10 + 3, 303, 4, 4);
      lv_obj_set_style_radius(dots[i], 2, LV_PART_MAIN);
      lv_obj_set_style_bg_opa(dots[i], LV_OPA_COVER, LV_PART_MAIN);
      lv_obj_remove_flag(dots[i], LV_OBJ_FLAG_CLICKABLE);
    }
    for (size_t i = 0; i < blocks.size(); i++) make(blocks[i], (void *) (intptr_t) i);
    draw();
  }

  void make(Block &b, void *index) {
    int w = b.width(), h = b.height();
    b.box = plain(screens[b.page], b.left(), b.top(), w, h);
    lv_obj_set_style_radius(b.box, 12, LV_PART_MAIN);
    lv_obj_set_style_text_color(b.box, lv_color_hex(WHITE), LV_PART_MAIN);
    bool tall = b.h > 1;
    switch (b.kind) {
      case 't': {
        lv_obj_set_style_bg_opa(b.box, LV_OPA_COVER, LV_PART_MAIN);
        lv_obj_set_style_pad_hor(b.box, 9, LV_PART_MAIN);
        lv_obj_set_style_pad_ver(b.box, tall ? 8 : 3, LV_PART_MAIN);
        lv_obj_set_style_opa(b.box, LV_OPA_70, LV_STATE_PRESSED);
        int inner = w - 18;
        if (tall) {
          b.icon = label(b.box, fonts.icon, WHITE);
          lv_obj_set_y(b.icon, -4);
          b.extra = label(b.box, fonts.small_icon, WHITE);
          lv_obj_align(b.extra, LV_ALIGN_TOP_RIGHT, 0, 0);
          b.title = label(b.box, fonts.text, WHITE);
          int lines = h > 90 ? 2 : 1;
          lv_label_set_long_mode(b.title, LV_LABEL_LONG_DOT);
          lv_obj_set_width(b.title, inner);
          lv_obj_set_style_max_height(b.title, lines * lv_font_get_line_height(fonts.text), LV_PART_MAIN);
          lv_obj_align(b.title, LV_ALIGN_BOTTOM_LEFT, 0, -lv_font_get_line_height(fonts.small));
        } else {
          b.title = label(b.box, fonts.text, WHITE);
          cut(b.title, b.w > 2 ? inner - 42 : inner, fonts.text);
        }
        b.text = label(b.box, fonts.small, PALE);
        cut(b.text, b.w > 2 && !tall ? inner - 42 : inner, fonts.small);
        lv_obj_align(b.text, LV_ALIGN_BOTTOM_LEFT, 0, 0);
        if (tall || b.w > 2) {  // a switch looks like one where there is room
          b.fill = plain(b.box, 0, 0, 34, 20);
          lv_obj_align(b.fill, tall ? LV_ALIGN_TOP_RIGHT : LV_ALIGN_RIGHT_MID, 0, 0);
          lv_obj_set_style_radius(b.fill, 10, LV_PART_MAIN);
          lv_obj_set_style_bg_opa(b.fill, LV_OPA_COVER, LV_PART_MAIN);
          lv_obj_remove_flag(b.fill, LV_OBJ_FLAG_CLICKABLE);
          lv_obj_t *knob = plain(b.fill, 3, 3, 14, 14);
          lv_obj_set_style_radius(knob, 7, LV_PART_MAIN);
          lv_obj_set_style_bg_color(knob, lv_color_hex(WHITE), LV_PART_MAIN);
          lv_obj_set_style_bg_opa(knob, LV_OPA_COVER, LV_PART_MAIN);
          lv_obj_remove_flag(knob, LV_OBJ_FLAG_CLICKABLE);
        }
        lv_obj_add_event_cb(b.box, touched, LV_EVENT_SHORT_CLICKED, index);
        lv_obj_add_event_cb(b.box, touched, LV_EVENT_LONG_PRESSED, index);
        break;
      }
      case 's': {
        lv_obj_set_style_bg_opa(b.box, LV_OPA_COVER, LV_PART_MAIN);
        lv_obj_set_style_bg_color(b.box, lv_color_hex(CARD), LV_PART_MAIN);
        lv_obj_remove_flag(b.box, LV_OBJ_FLAG_GESTURE_BUBBLE);  // sliding is not turning the page
        lv_obj_add_flag(b.box, LV_OBJ_FLAG_PRESS_LOCK);
        b.fill = plain(b.box, 0, 0, w, h);
        lv_obj_set_style_radius(b.fill, 12, LV_PART_MAIN);
        lv_obj_set_style_bg_opa(b.fill, LV_OPA_COVER, LV_PART_MAIN);
        lv_obj_remove_flag(b.fill, LV_OBJ_FLAG_CLICKABLE);
        b.icon = label(b.box, fonts.icon, WHITE);
        b.text = label(b.box, fonts.text, WHITE);
        if (b.upright()) {
          lv_obj_align(b.icon, LV_ALIGN_BOTTOM_MID, 0, -8);
          lv_obj_align(b.text, LV_ALIGN_TOP_MID, 0, 8);
          if (b.w > 1 && b.h > 2) {
            b.title = label(b.box, fonts.small, WHITE);
            cut(b.title, w - 16, fonts.small);
            lv_obj_set_style_text_align(b.title, LV_TEXT_ALIGN_CENTER, LV_PART_MAIN);
            lv_obj_align(b.title, LV_ALIGN_TOP_MID, 0, 30);
          }
        } else {
          lv_obj_align(b.icon, LV_ALIGN_LEFT_MID, 10, 0);
          lv_obj_align(b.text, LV_ALIGN_RIGHT_MID, -10, 0);
          if (b.w > 2) {
            b.title = label(b.box, fonts.text, WHITE);
            cut(b.title, w - 46 - 58, fonts.text);
            lv_obj_align(b.title, LV_ALIGN_LEFT_MID, 46, 0);
          }
        }
        for (auto e : {LV_EVENT_PRESSED, LV_EVENT_PRESSING, LV_EVENT_RELEASED, LV_EVENT_PRESS_LOST}) lv_obj_add_event_cb(b.box, slid, e, index);
        break;
      }
      case 'm':
        lv_obj_set_style_bg_opa(b.box, LV_OPA_COVER, LV_PART_MAIN);
        lv_obj_set_style_bg_color(b.box, lv_color_hex(ACCENT), LV_PART_MAIN);
        lv_obj_set_style_radius(b.box, std::min(w, h) / 2, LV_PART_MAIN);
        lv_obj_set_style_opa(b.box, LV_OPA_70, LV_STATE_PRESSED);
        b.icon = label(b.box, tall && b.w > 1 ? fonts.big_icon : fonts.icon, WHITE);
        lv_label_set_text(b.icon, "\U0000e029");
        lv_obj_center(b.icon);
        lv_obj_add_event_cb(b.box, touched, LV_EVENT_SHORT_CLICKED, index);
        break;
      case 'c':
        b.text = label(b.box, tall && b.w == 4 ? fonts.clock : tall && b.w == 3 ? fonts.value : fonts.middle, WHITE);
        lv_obj_center(b.text);
        break;
      case 'r':
        if (tall) {
          b.text = label(b.box, b.w > 2 ? fonts.value : fonts.middle, WHITE);
          b.title = label(b.box, fonts.small, PALE);
          cut(b.title, w, fonts.small);
          lv_obj_set_style_text_align(b.title, LV_TEXT_ALIGN_CENTER, LV_PART_MAIN);
          lv_obj_align(b.text, LV_ALIGN_CENTER, 0, -8);
          lv_obj_align(b.title, LV_ALIGN_CENTER, 0, b.w > 2 ? 28 : 22);
        } else {
          b.text = label(b.box, fonts.title, b.w > 2 ? WHITE : PALE);
          lv_obj_align(b.text, b.w > 2 ? LV_ALIGN_LEFT_MID : LV_ALIGN_CENTER, b.w > 2 ? 6 : 0, 0);
          if (b.w > 2) {
            b.title = label(b.box, fonts.small, PALE);
            cut(b.title, w - 84, fonts.small);
            lv_obj_align(b.title, LV_ALIGN_LEFT_MID, 84, 1);
          }
        }
        break;
      case 'w':
        b.icon = label(b.box, tall ? fonts.big_icon : fonts.icon, WHITE);
        b.text = label(b.box, tall ? (b.w > 2 ? fonts.value : fonts.middle) : fonts.text, WHITE);
        b.title = label(b.box, fonts.small, PALE);
        if (tall) {
          cut(b.title, w - 12, fonts.small);
          bool wide = b.w > 2;
          lv_obj_align(b.icon, LV_ALIGN_CENTER, wide ? -50 : -28, -10);
          lv_obj_align(b.text, LV_ALIGN_CENTER, wide ? 34 : 28, -10);
          lv_obj_set_style_text_align(b.title, LV_TEXT_ALIGN_CENTER, LV_PART_MAIN);
          lv_obj_align(b.title, LV_ALIGN_CENTER, 0, 28);
        } else {
          lv_obj_align(b.icon, LV_ALIGN_LEFT_MID, 4, 0);
          lv_obj_align(b.text, LV_ALIGN_LEFT_MID, 38, -9);
          cut(b.title, w - 38, fonts.small);
          lv_obj_align(b.title, LV_ALIGN_LEFT_MID, 38, 9);
        }
        break;
      case 'd':
        for (int i = 0; i < b.w; i++) {
          int part = w / b.w;
          lv_obj_t *day = plain(b.box, i * part, 0, part, h);
          lv_obj_remove_flag(day, LV_OBJ_FLAG_CLICKABLE);
          lv_obj_t *name = label(day, fonts.small, PALE), *icon = label(day, tall ? fonts.icon : fonts.small_icon, WHITE);
          lv_obj_t *high = label(day, tall ? fonts.text : fonts.small, WHITE), *low = label(day, fonts.small, PALE);
          if (tall) {
            lv_obj_align(name, LV_ALIGN_CENTER, 0, -36);
            lv_obj_align(icon, LV_ALIGN_CENTER, 0, -12);
            lv_obj_align(high, LV_ALIGN_CENTER, 0, 14);
            lv_obj_align(low, LV_ALIGN_CENTER, 0, 33);
          } else {
            lv_obj_align(name, LV_ALIGN_CENTER, 0, -12);
            lv_obj_align(icon, LV_ALIGN_CENTER, -14, 9);
            lv_obj_align(high, LV_ALIGN_CENTER, 13, 9);
            show(low, false);
          }
          for (auto *o : {name, icon, high, low}) b.days.push_back(o);
        }
        break;
      case 'g':
        b.title = label(b.box, fonts.small, WHITE);
        cut(b.title, w - 8, fonts.small);
        lv_obj_set_pos(b.title, 4, 0);
        b.text = label(b.box, fonts.small, PALE);
        lv_obj_align(b.text, LV_ALIGN_BOTTOM_LEFT, 4, 0);
        b.extra = label(b.box, fonts.small, PALE);
        lv_obj_align(b.extra, LV_ALIGN_BOTTOM_RIGHT, -4, 0);
        lv_obj_add_event_cb(b.box, plot, LV_EVENT_DRAW_MAIN_END, index);
        break;
      default:
        break;
    }
    // Clicks on what is only for looking at leave the resting screen; a swipe passes through.
    if (b.kind != 't' && b.kind != 's' && b.kind != 'm') {
      if (b.page == REST) lv_obj_add_event_cb(b.box, touched, LV_EVENT_SHORT_CLICKED, index);
      else lv_obj_remove_flag(b.box, LV_OBJ_FLAG_CLICKABLE);
    }
  }

  std::string state_text(const Tile &t) const {
    bool cover = t.icon == "cover";
    if (t.state == UNAVAILABLE) return words.unavailable;
    if (t.state == RUN) return words.scene;
    if (t.state == OFF) return cover ? words.closed : words.off;
    if (cover && (t.unit == NONE || t.value >= t.high)) return words.open;
    return t.unit != NONE ? number(t.value, t.unit) : words.on;
  }

  float value_of(int slot) const {
    if (slot == held) return held_value;
    const Tile *t = at(slot);
    return t == nullptr ? 0 : t->value;
  }

  void draw() {
    if (screens[0] == nullptr) return;
    int n = pages();
    page = std::min(page, n - 1);
    for (int i = 0; i < PAGES; i++) {
      show(screens[i], i == page);
      show(dots[i], n > 1 && i < n);
      lv_obj_set_style_bg_color(dots[i], lv_color_hex(i == page ? WHITE : 0x6A605A), LV_PART_MAIN);
    }
    for (auto &b : blocks) draw(b);
  }

  void draw(Block &b) {
    switch (b.kind) {
      case 't': {
        const Tile *t = at(b.slot);
        bool ready = t != nullptr && !t->icon.empty();
        show(b.box, ready);
        if (!ready) return;
        bool on = t->state == ON, sw = b.fill != nullptr && t->icon == "switch" && t->state != UNAVAILABLE;
        lv_obj_set_style_bg_color(b.box, lv_color_hex(on ? ACCENT : CARD), LV_PART_MAIN);
        if (b.icon != nullptr) write(b.icon, symbol(t->icon));
        write(b.title, t->name);
        write(b.text, state_text(*t));
        lv_obj_set_style_text_color(b.title, lv_color_hex(t->state == UNAVAILABLE ? PALE : WHITE), LV_PART_MAIN);
        lv_obj_set_style_text_color(b.text, lv_color_hex(on ? 0xFFE3D6 : PALE), LV_PART_MAIN);
        show(b.fill, sw);
        if (sw) {
          lv_obj_set_style_bg_color(b.fill, lv_color_hex(on ? 0x712B13 : 0x5A4F48), LV_PART_MAIN);
          lv_obj_set_x(lv_obj_get_child(b.fill, 0), on ? 17 : 3);
        }
        if (b.extra != nullptr) write(b.extra, t->unit != NONE ? "\U0000e429" : "");
        break;
      }
      case 's': {
        const Tile *t = at(b.slot);
        bool ready = t != nullptr && !t->icon.empty();
        show(b.box, ready);
        if (!ready) return;
        write(b.icon, symbol(t->icon));
        if (b.title != nullptr) write(b.title, t->name);
        bool usable = t->unit != NONE && t->high > t->low;
        float v = value_of(b.slot), part = usable ? std::min(1.0f, std::max(0.0f, (v - t->low) / (t->high - t->low))) : 0;
        bool lit = b.slot == held || t->state == ON;
        write(b.text, !usable ? (t->state == UNAVAILABLE ? "–" : "") : number(v, t->unit));
        show(b.fill, part > 0);
        lv_obj_set_style_bg_color(b.fill, lv_color_hex(lit ? ACCENT : GREY), LV_PART_MAIN);
        // Never shorter than its round ends; `slid` reads the finger the same way.
        int w = b.width(), h = b.height();
        if (b.upright()) {
          int size = 24 + (int) ((h - 24) * part);
          lv_obj_set_size(b.fill, w, size);
          lv_obj_set_y(b.fill, h - size);
        } else {
          lv_obj_set_width(b.fill, 24 + (int) ((w - 24) * part));
        }
        break;
      }
      case 'c':
        write(b.text, clock);
        break;
      case 'r':
        write(b.text, temperature);
        if (b.title != nullptr) write(b.title, room);
        break;
      case 'w': {
        bool known = !weather.temperature.empty();
        write(b.icon, known ? sky_symbol(weather.sky) : "");
        write(b.text, known ? weather.temperature : "–");
        std::string sky = sky_word(weather.sky);
        bool narrow = b.w < 3 && b.h < 2;  // the picture says what kind of weather it is
        if (weather.when == UNTIL) sky = (narrow ? "" : sky + " ") + words.until + " " + weather.at;
        if (weather.when == FROM) sky = sky_word(weather.next) + " " + (narrow ? "" : words.from + " ") + weather.at;
        write(b.title, known ? sky : "");
        break;
      }
      case 'd': {
        auto names = split(words.days, ',');
        for (size_t i = 0; i * 4 + 3 < b.days.size(); i++) {
          bool known = i < weather.days.size();
          const Weather::Day *d = known ? &weather.days[i] : nullptr;
          write(b.days[i * 4], known && d->weekday >= 0 && d->weekday < (int) names.size() ? names[d->weekday] : "");
          write(b.days[i * 4 + 1], known ? sky_symbol(d->sky) : "");
          write(b.days[i * 4 + 2], known ? d->high : "");
          write(b.days[i * 4 + 3], known ? d->low : "");
        }
        break;
      }
      case 'g': {
        std::string s = curve.now;
        if (!curve.next.empty()) s += (s.empty() ? "" : " · ") + curve.next + " " + words.from + " " + curve.next_at;
        write(b.title, s);
        write(b.text, curve.from);
        write(b.extra, curve.to);
        break;
      }
      default:
        break;
    }
  }

  std::string sky_word(const std::string &sky) const {
    for (auto &pair : split(words.sky, '|')) {
      size_t eq = pair.find('=');
      if (eq != std::string::npos && pair.compare(0, eq, sky) == 0) return pair.substr(eq + 1);
    }
    return "";
  }

  void set_weather(const std::string &sky, const std::string &temperature, const std::string &next, int when, const std::string &at, const std::string &days) {
    weather = {sky, temperature, next, at, when, {}};
    for (auto &one : split(days, ';')) {
      auto f = split(one, ':');
      if (f.size() == 4) weather.days.push_back({atoi(f[0].c_str()), f[1], f[2], f[3]});
    }
    draw();
  }

  // Tenths of a degree with commas; nothing between two commas: not known.
  void set_curve(const std::string &points, int at, const std::string &now, const std::string &next, const std::string &next_at, const std::string &from,
                 const std::string &to) {
    curve = {{}, at, now, next, next_at, from, to};
    for (auto &p : split(points, ',')) curve.points.push_back(p.empty() ? -999.0f : atoi(p.c_str()) / 10.0f);
    draw();
    for (auto &b : blocks) if (b.kind == 'g') lv_obj_invalidate(b.box);
  }

  // Once a second: the device has had its time to report what the finger set.
  void settle() {
    if (held >= 0 && !dragging && (int32_t) (lv_tick_get() - held_until) >= 0) {
      held = -1;
      draw();
    }
  }

  static Block *block_of(lv_event_t *e);
  static bool corner(const Block *b);
  static void touched(lv_event_t *e);
  static void slid(lv_event_t *e);
  static void plot(lv_event_t *e);
};
inline Panel panel;

inline Block *Panel::block_of(lv_event_t *e) {
  size_t i = (size_t) (intptr_t) lv_event_get_user_data(e);
  return i < panel.blocks.size() ? &panel.blocks[i] : nullptr;
}

// The sign in a big button's corner: the same as holding it, for those who do not know.
inline bool Panel::corner(const Block *b) {
  const Tile *t = panel.at(b->slot);
  if (t == nullptr || t->unit == NONE || b->h < 2) return false;
  lv_point_t p;
  lv_indev_get_point(lv_indev_active(), &p);
  lv_area_t a;
  lv_obj_get_coords(b->box, &a);
  return p.x > a.x2 - 44 && p.y < a.y1 + 44;
}

inline void Panel::touched(lv_event_t *e) {
  Block *b = block_of(e);
  if (b == nullptr) return;
  bool hold = lv_event_get_code(e) == LV_EVENT_LONG_PRESSED;
  if (b->kind == 'm') panel.on_talk();
  else if (b->kind != 't') panel.on_leave();
  else if (hold || corner(b)) panel.on_open(b->slot);
  else panel.on_tap(b->slot);
}

inline void Panel::slid(lv_event_t *e) {
  Block *b = block_of(e);
  const Tile *t = b == nullptr ? nullptr : panel.at(b->slot);
  if (t == nullptr || t->unit == NONE || t->high <= t->low) return;
  auto code = lv_event_get_code(e);
  if (code == LV_EVENT_RELEASED || code == LV_EVENT_PRESS_LOST) {
    if (!panel.dragging) return;
    panel.dragging = false;
    panel.held_until = lv_tick_get() + 1500;
    panel.on_set(b->slot, panel.held_value);
    return;
  }
  lv_point_t p;
  lv_indev_get_point(lv_indev_active(), &p);
  lv_area_t a;
  lv_obj_get_coords(b->box, &a);
  float part = b->upright() ? (a.y2 - 12 - p.y) / (float) (b->height() - 24) : (p.x - a.x1 - 12) / (float) (b->width() - 24);
  part = std::min(1.0f, std::max(0.0f, part));
  float v = snap(*t, t->low + part * (t->high - t->low));
  if (panel.dragging && panel.held == b->slot && v == panel.held_value) return;
  panel.held = b->slot;
  panel.held_value = v;
  panel.dragging = true;
  for (auto &o : panel.blocks) if (o.kind == 's' && o.slot == b->slot) panel.draw(o);
}

// The temperature: a line up to now, dashes for the plan.
inline void Panel::plot(lv_event_t *e) {
  Block *b = block_of(e);
  auto &c = panel.curve;
  int n = c.points.size();
  if (b == nullptr || n < 2) return;
  float low = 999, high = -999;
  for (float v : c.points) if (v > UNKNOWN) { low = std::min(low, v); high = std::max(high, v); }
  if (high < low) return;
  float middle = (low + high) / 2, half = std::max(1.0f, (high - low) / 2);  // a steady room is a flat line
  lv_area_t a;
  lv_obj_get_coords(b->box, &a);
  int left = a.x1 + 6, right = a.x2 - 6, top = a.y1 + 24, bottom = a.y2 - 22;
  auto x = [&](int i) { return left + (right - left) * i / (float) (n - 1); };
  auto y = [&](float v) { return bottom - (v - (middle - half)) / (2 * half) * (bottom - top); };
  lv_layer_t *layer = lv_event_get_layer(e);
  lv_draw_line_dsc_t line;
  lv_draw_line_dsc_init(&line);
  line.round_start = line.round_end = 1;
  line.color = lv_color_hex(CURVE);
  for (int i = 0; i + 1 < n; i++) {
    bool plan = i >= c.at;
    if (c.points[i] <= UNKNOWN || c.points[i + 1] <= UNKNOWN || (plan && (i - c.at) % 2 == 1)) continue;
    line.width = plan ? 2 : 3;
    line.p1.x = x(i); line.p1.y = y(c.points[i]);
    line.p2.x = x(i + 1); line.p2.y = y(c.points[i + 1]);
    lv_draw_line(layer, &line);
  }
  if (c.at >= 0 && c.at < n && c.points[c.at] > UNKNOWN) {
    lv_draw_rect_dsc_t dot;
    lv_draw_rect_dsc_init(&dot);
    dot.radius = LV_RADIUS_CIRCLE;
    dot.bg_color = lv_color_hex(WHITE);
    int cx = (int) x(c.at), cy = (int) y(c.points[c.at]);
    lv_area_t at = {cx - 4, cy - 4, cx + 4, cy + 4};
    lv_draw_rect(layer, &dot, &at);
  }
}

}  // namespace alfred
