// Used by features/sounds.yaml.
#pragma once

#include <cstddef>
#include <cstdint>
#include <string>

#include "esphome/core/hal.h"

namespace alfred {

/// The sound being handed to the speaker, piece by piece.
struct Player {
  static constexpr size_t HEADER = 44;
  static constexpr uint32_t GIVE_UP_MS = 5000;

  const uint8_t *at = nullptr;
  size_t left = 0;
  uint32_t since = 0;
  size_t answer = 0;  // letters in the answer on the screen; 0: none, or it is spoken

  void start(const uint8_t *wav, size_t length) {
    if (length <= HEADER) return;
    at = wav + HEADER;
    left = length - HEADER;
    since = esphome::millis();
  }
  void wrote(size_t bytes) {
    at += bytes;
    left -= bytes;
  }
  bool busy() {
    if (esphome::millis() - since > GIVE_UP_MS) left = 0;  // the speaker does not work
    return left > 0;
  }
};
inline Player player;

/// Is `hour` in the quiet hours? They may pass midnight; the same hour twice means none.
inline bool within(int hour, int from, int until) {
  return from <= until ? hour >= from && hour < until : hour >= from || hour < until;
}

/// Percent to the level of the sound chip: 100 is the recording as it is, 0 silence, and equal
/// steps sound equal (40 dB in between; the chip counts half decibels, 191 of 255 is 0 dB).
inline float loudness(float percent) {
  return percent <= 0 ? 0.0f : (191.0f - 0.8f * (100.0f - percent)) / 255.0f;
}

inline size_t letters(const std::string &s) {
  size_t n = 0;
  for (char c : s) n += (c & 0xC0) != 0x80;
  return n;
}

}  // namespace alfred
