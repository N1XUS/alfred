// Used by features/shared-base.yaml.
#pragma once

#include "esphome/components/esphome/ota/ota_esphome.h"
#include "esphome/core/helpers.h"

/// 32 random bytes as text: a password nobody can know, for updates sent without the board's key.
inline std::string alfred_random_password() {
  uint8_t bytes[32];
  esphome::random_bytes(bytes, sizeof(bytes));
  return esphome::format_hex(bytes, sizeof(bytes));
}
