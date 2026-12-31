// The voice on the touch panel: a ring of light that listens and thinks, and becomes a check mark,
// a warning or a cross when the command is over. After VoiceOrb of Rivet.
//
// Every shape is a table of distances: how far each point of the picture is from its line. A mix of
// two tables is a shape in between, so shapes pour into each other, and one picture costs the
// board the same whatever it shows. No LVGL in here: the picture is plain RGB565.
#pragma once
#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstdlib>

// Fast code for the picture only: with all of the firmware built this way, the wake word's code no
// longer fits in the cache, and it misses what is said.
#pragma GCC push_options
#pragma GCC optimize("O2")

namespace alfred {

class Orb {
 public:
  static constexpr int SIZE = 160;
  enum Look { LISTENING, THINKING, DONE, VALUE, ANSWER, UNKNOWN, FAILED };

  /// Bytes for the tables of distances, 64 KB. In the fast memory: from the slow one they would push
  /// the wake word's model out of the cache, and it would miss what is said.
  static const size_t TABLES;

  /// Fills them; takes a moment, so once, before the first picture. Without memory nothing is drawn.
  void begin(void *memory) {
    if (memory == nullptr) return;
    this->tables_ = static_cast<Tables *>(memory);
    for (int y = 0; y < SIZE; y++) {
      for (int x = 0; x < SIZE; x++) {
        const float px = x + 0.5f - HALF, py = y + 0.5f - HALF;
        this->tables_->check[y][x] = nearby(std::min(line(px, py, -42, 3, -14, 31), line(px, py, -14, 31, 42, -27)));
        if (x < HALF) continue;
        this->tables_->warning[y][x - HALF] =
            nearby(std::min({std::fabs(triangle(px, py)), line(px, py, 0, -16, 0, 7), line(px, py, 0, 20, 0, 20.5f)}));
        if (y < HALF) continue;
        this->tables_->radius[y - HALF][x - HALF] = fixed(std::sqrt(px * px + py * py));
        this->tables_->angle[y - HALF][x - HALF] = (uint8_t) (int) std::lround(std::atan2(py, px) * ANGLES / TAU);
        this->tables_->cross[y - HALF][x - HALF] = nearby(line(px, py, 0, 0, 30, 30));
      }
    }
    for (int i = 0; i < STEPS; i++) this->fall_[i] = std::exp(-i / 48.0f);
  }

  /// `at_once`: nothing was shown before it.
  void look(Look look, bool at_once = false) {
    this->look_ = look;
    this->age_ = 0;
    if (!at_once) return;
    this->shape_[0] = {1, 0};
    for (int i = 1; i < SHAPES; i++) this->shape_[i] = {0, 0};
    this->think_ = look == THINKING;
    this->small_ = look == ANSWER;
    this->loud_ = 0;
    std::copy_n(COLORS[palette()], STOPS * 3, this->color_);
  }

  /// How loud the microphone is, 0 to 1. From any task.
  void hear(float level) { this->heard_ = level; }

  /// A result has taken its shape: nothing moves any more, and the board has its time for the wake word.
  bool still() const { return this->look_ != LISTENING && this->look_ != THINKING && this->age_ > 1.5f; }

  /// The next picture, `delta` seconds after the last one: SIZE × SIZE points on `BACK`.
  void draw(uint16_t *out, float delta) {
    if (this->tables_ == nullptr) return;
    this->step(std::min(delta, 0.1f));
    this->prepare();
    const int32_t ring = std::lround(this->shape_[RING].at * 256), check = std::lround(this->shape_[CHECK].at * 256),
                  warning = std::lround(this->shape_[WARNING].at * 256), cross = std::lround(this->shape_[CROSS].at * 256);
    const int32_t radius = fixed(this->radius_);
    // A shape on its own needs no mixing: most pictures.
    if (ring == 256 && (check | warning | cross) == 0) {
      this->paint(out, [=](const Point &p) { return p.radius - radius; });
    } else if (check == 256 && (ring | warning | cross) == 0) {
      this->paint(out, [](const Point &p) { return p.check; });
    } else {
      this->paint(out, [=](const Point &p) {
        return (ring * (p.radius - radius) + check * p.check + warning * p.warning + cross * p.cross) >> 8;
      });
    }
  }

 private:
  static constexpr int HALF = SIZE / 2, ANGLES = 256, STEPS = 256, STRANDS = 6, STOPS = 3;
  static constexpr float TAU = 6.2831853f;
  // The panel's own background, 0x181410. Dithering adds up to 7: the darkest shade stays the same.
  static constexpr uint32_t BACK_R = 0x18, BACK_G = 0x14, BACK_B = 0x10;
  static constexpr uint8_t DITHER[4][4] = {{0, 8, 2, 10}, {12, 4, 14, 6}, {3, 11, 1, 9}, {15, 7, 13, 5}};
  enum Shape { RING, CHECK, WARNING, CROSS, SHAPES };
  // Alfred's orange, done, take care, failed.
  static constexpr float COLORS[4][STOPS * 3] = {
      {255, 140, 72, 228, 84, 40, 255, 190, 110},
      {60, 230, 140, 34, 196, 150, 160, 255, 190},
      {255, 180, 40, 255, 120, 40, 255, 205, 90},
      {255, 92, 84, 226, 56, 66, 255, 150, 120},
  };

  // What is the same on both sides is kept once.
  struct Tables {
    int16_t radius[HALF][HALF];
    uint8_t angle[HALF][HALF], cross[HALF][HALF], warning[SIZE][HALF], check[SIZE][SIZE];
  };
  struct Point {  // distances in 1/16 of a point
    int32_t radius, check, warning, cross;
  };
  struct Strand {
    int16_t offset;
    uint16_t sharpness;
  };
  struct Spring {
    float at, speed;
  };

  static int16_t fixed(float v) { return (int16_t) std::lround(v * 16); }
  /// Distances to a figure: in 1/8 of a point, and none above 32 points, where its light has ended.
  static uint8_t nearby(float v) { return (uint8_t) std::min(255L, std::lround(v * 8)); }
  static float line(float x, float y, float ax, float ay, float bx, float by) {
    const float dx = bx - ax, dy = by - ay;
    const float t = std::clamp(((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy), 0.0f, 1.0f);
    return std::hypot(x - ax - t * dx, y - ay - t * dy);
  }
  /// Round corners: a smaller triangle, and everything within 13 points of it. Negative inside.
  static float triangle(float x, float y) {
    constexpr float X[] = {0, 33, -33}, Y[] = {-33, 24, 24};
    float nearest = 1e6f;
    bool inside = true;
    for (int i = 0; i < 3; i++) {
      const int j = (i + 1) % 3;
      nearest = std::min(nearest, line(x, y, X[i], Y[i], X[j], Y[j]));
      if ((X[j] - X[i]) * (y - Y[i]) - (Y[j] - Y[i]) * (x - X[i]) < 0) inside = false;
    }
    return (inside ? -nearest : nearest) - 13;
  }

  int palette() const {
    switch (this->look_) {
      case DONE:
      case VALUE: return 1;
      case UNKNOWN: return 2;
      case FAILED: return 3;
      default: return 0;
    }
  }

  /// `distance`: of a point from the line, in 1/16 of a point.
  template<typename Distance> void paint(uint16_t *out, Distance distance) {
    constexpr uint16_t DARK = (BACK_R >> 3) << 11 | (BACK_G >> 2) << 5 | BACK_B >> 3;
    const Tables &t = *this->tables_;
    const int32_t dark = std::max(this->dark_, this->widest_);
    const int count = this->count_;
    for (int y = 0; y < SIZE; y++) {
      const uint8_t *dither = DITHER[y & 3];
      const bool top = y < HALF;
      const int across = top ? HALF - 1 - y : y - HALF;
      for (int x = 0; x < SIZE; x++) {
        const bool left = x < HALF;
        const int along = left ? HALF - 1 - x : x - HALF;
        const int32_t d = distance(Point{t.radius[across][along], t.check[y][x] * 2, t.warning[y][along] * 2, t.cross[across][along] * 2}), far = std::abs(d) >> 3;
        if (far >= dark) {
          *out++ = DARK;
          continue;
        }
        const int turned = t.angle[across][along];
        const uint8_t angle = left ? (top ? ANGLES / 2 + turned : ANGLES / 2 - turned) : (top ? -turned : turned);
        uint32_t light = far < STEPS ? this->halo_[far] : 0;
        if (far < this->reach_[angle]) {
          const Strand *s = this->strands_[angle];
          for (int i = 0; i < count; i++) {
            const uint32_t at = (uint32_t) (std::abs(d - s[i].offset) * s[i].sharpness) >> 8;
            if (at < STEPS) light += this->glow_[i][at];
          }
        }
        // Light adds up: the colour first, then towards white.
        const uint8_t *c = this->wheel_[angle];
        const uint32_t white = light > 256 ? (light - 256) >> 2 : 0, own = std::min<uint32_t>(light, 256), more = dither[x & 3];
        const uint32_t r = std::min<uint32_t>(255, BACK_R + ((c[0] * own) >> 8) + white + (more >> 1));
        const uint32_t g = std::min<uint32_t>(255, BACK_G + ((c[1] * own) >> 8) + white + (more >> 2));
        const uint32_t b = std::min<uint32_t>(255, BACK_B + ((c[2] * own) >> 8) + white + (more >> 1));
        *out++ = (uint16_t) ((r >> 3) << 11 | (g >> 2) << 5 | b >> 3);
      }
    }
  }

  void step(float delta) {
    const int goal = this->look_ == DONE ? CHECK : this->look_ == UNKNOWN ? WARNING : this->look_ == FAILED ? CROSS : RING;
    // Short steps: a spring must not run away when a picture took long.
    const int parts = std::max(1, (int) std::ceil(delta / 0.01f));
    const float part = delta / parts;
    for (int i = 0; i < SHAPES; i++) {
      Spring &s = this->shape_[i];
      for (int n = 0; n < parts; n++) {
        s.speed += (((i == goal) - s.at) * 170 - s.speed * 19) * part;
        s.at += s.speed * part;
      }
    }
    const float soon = 1 - std::exp(-delta * 7), sooner = 1 - std::exp(-delta * 16);
    this->time_ += delta;
    this->age_ += delta;
    this->think_ += ((this->look_ == THINKING) - this->think_) * soon;
    this->small_ += ((this->look_ == ANSWER) - this->small_) * soon;
    const float voice = this->look_ == LISTENING ? this->heard_.load() : this->look_ == ANSWER ? 0.25f : 0.0f;
    this->loud_ += (std::clamp(voice, 0.0f, 1.0f) - this->loud_) * sooner;
    const float *colors = COLORS[palette()];
    for (int i = 0; i < STOPS * 3; i++) this->color_[i] += (colors[i] - this->color_[i]) * soon;
    this->turn_ = std::fmod(this->turn_ + delta * (0.35f + 2.2f * this->think_), TAU);
    this->radius_ = (49 + 4 * this->loud_ - 3 * this->think_) * (1 - 0.5f * this->small_);
  }

  void prepare() {
    const float t = this->time_, T = this->think_, size = 1 - 0.45f * this->small_;
    const float round = std::clamp(this->shape_[RING].at, 0.0f, 1.0f);  // the rest is a figure: calmer, and one line
    const float calm = 0.12f + 0.88f * round;
    static constexpr float SPEED[STRANDS] = {1.5f, -1.1f, 0.9f, -1.6f, 0, 0};
    this->count_ = T > 0.97f ? 4 : STRANDS;
    std::fill_n(this->reach_, ANGLES, 0);
    this->widest_ = 0;
    for (int i = 0; i < this->count_; i++) {
      const bool last = i == STRANDS - 1, big = i < 2;
      const float u = i / 5.0f - 0.5f, q = last ? 1.5f : u, wave = (0.06f + 0.2f * this->loud_) * (last ? 0.8f : 1.0f);
      const float phase = t * SPEED[i] + i * 1.9f, place = last ? -0.05f : u * 0.07f;
      for (int k = 0; k < ANGLES; k++) {
        const float a = k * TAU / ANGLES;
        const float waves = wave * (0.45f * wavy(2 * a + t * 0.7f + q * 1.1f) + 0.35f * wavy(3 * a - t * 0.9f + q * 1.5f) + 0.25f * wavy(4 * a + t * 1.2f + q * 1.7f));
        const float bright = 0.5f + 0.5f * wavy(a + t * 0.8f + i * 1.3f), run = 0.5f + 0.5f * wavy(a - phase + TAU / 4);
        const float ring = (big ? 0.012f : 0.05f) * wavy(2 * (a - phase * 0.6f) + TAU / 4);
        const float offset = 49 * size * calm * ((waves + place) * (1 - T) + ring * T);
        const float wide = 49 * size * ((0.014f + 0.045f * bright * bright) * (1 - T) + (i > 3 ? 0.01f : 0.014f + (big ? 0.075f : 0.02f) * run * run) * T);
        const float width = std::max(0.8f, wide * round + 2.6f * (1 - round));
        this->strands_[k][i] = {fixed(offset), (uint16_t) std::min(65535.0f, 48.0f * 256 / (width * 16))};
        this->reach_[k] = std::max(this->reach_[k], (uint8_t) std::min(255.0f, (std::fabs(offset) + 5 * width) * 2 + 1));
        this->widest_ = std::max<int>(this->widest_, this->reach_[k]);
      }
      const float power = 256 * 0.46f * (i > 3 ? 1 - T : 1);
      for (int k = 0; k < STEPS; k++) this->glow_[i][k] = (uint16_t) (this->fall_[k] * power);
    }
    for (int k = 0; k < STEPS; k++) {
      const float away = k / 2.0f;  // points
      this->halo_[k] = (uint16_t) (256 * (0.20f + 0.10f * this->loud_) * std::exp(-away / (8.5f * size)));
      if (this->halo_[k] > 2) this->dark_ = k + 1;
    }
    for (int k = 0; k < ANGLES; k++) {
      float at = (k * TAU / ANGLES - this->turn_) / TAU;
      at = (at - std::floor(at)) * STOPS;
      const int from = (int) at % STOPS, to = (from + 1) % STOPS;
      const float share = at - std::floor(at);
      for (int c = 0; c < 3; c++) this->wheel_[k][c] = (uint8_t) (this->color_[from * 3 + c] * (1 - share) + this->color_[to * 3 + c] * share);
    }
  }

  /// A quick sine: the tables above ask for thousands of them for every picture.
  static float wavy(float a) {
    a *= 1 / TAU;
    a -= std::floor(a + 0.5f);
    const float y = 8 * a - 16 * a * std::fabs(a);
    return y * (0.775f + 0.225f * std::fabs(y));
  }

  Tables *tables_ = nullptr;
  float fall_[STEPS];
  Strand strands_[ANGLES][STRANDS];
  uint16_t glow_[STRANDS][STEPS], halo_[STEPS];
  uint8_t wheel_[ANGLES][3];
  Spring shape_[SHAPES] = {{1, 0}, {0, 0}, {0, 0}, {0, 0}};
  float color_[STOPS * 3] = {255, 140, 72, 228, 84, 40, 255, 190, 110};
  float time_ = 0, age_ = 0, think_ = 0, small_ = 0, loud_ = 0, turn_ = 0, radius_ = 49;
  uint8_t reach_[ANGLES];  // how far from the line its strands go, in half points
  int widest_ = 0, dark_ = 0, count_ = STRANDS;
  Look look_ = LISTENING;
  std::atomic<float> heard_{0};
};

inline const size_t Orb::TABLES = sizeof(Orb::Tables);

}  // namespace alfred

#pragma GCC pop_options
