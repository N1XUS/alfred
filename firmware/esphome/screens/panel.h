// What the touch panel shows, as Alfred sent it (crates/alfred/src/integrations/esphome/panel.rs).
#pragma once
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <string>

namespace alfred {

constexpr int SLOTS = 12;
constexpr int PER_PAGE = 4;
constexpr float UNKNOWN = -200.0f;  // a temperature below this is not known

enum State { OFF = 0, ON = 1, UNAVAILABLE = 2, RUN = 3, WAITING = 4 };
enum Unit { NONE = 0, PERCENT = 1, DEGREES = 2 };

struct Tile {
  std::string icon, name;
  int state = OFF, unit = NONE;
  float value = 0, low = 0, high = 100, step = 1, now = -999;
};

struct Panel {
  int rev = 0, count = 0, page = 0;
  int present = -1;     // someone in the room: 1 yes, 0 no, -1 not known
  int open = -1;        // the tile whose own page is shown
  float edited = 0;     // the value being set there
  bool editing = false;  // the finger decides, not the news from Alfred
  Tile tiles[SLOTS];

  int pages() const { return std::max(1, (count + PER_PAGE - 1) / PER_PAGE); }
  const Tile *at(int slot) const { return slot >= 0 && slot < count && slot < SLOTS ? &tiles[slot] : nullptr; }
  const Tile *shown(int place) const { return at(page * PER_PAGE + place); }
  const Tile *opened() const { return at(open); }
};
inline Panel panel;

inline std::string number(float v, int unit) {
  char b[16];
  bool whole = std::fabs(v - std::round(v)) < 0.05f;
  snprintf(b, sizeof(b), whole ? "%.0f" : "%.1f", v);
  return std::string(b) + (unit == DEGREES ? "°" : unit == PERCENT ? " %" : "");
}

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
  return "\U0000e8ac";
}

}  // namespace alfred
