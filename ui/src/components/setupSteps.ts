// i18n: strict
// Setup journey steps as people see them (docs/journey.md): icon, title, why, action label. Shared by the Home
// "Next step" card, the chat's setup card and the setup sheet.
import { Bot, House, MapPin, MapPinned, ShieldCheck, Smartphone } from "lucide";
import type { IconData } from "../lib/icons.ts";
import { t } from "../lib/i18n.ts";
import type { StepId } from "../lib/journeySteps.ts";

export function stepIcon(id: StepId): IconData {
  switch (id) {
    case "house":
      return House;
    case "home_location":
      return MapPin;
    case "zones":
      return MapPinned;
    case "ai":
      return Bot;
    case "secure_connection":
      return ShieldCheck;
    case "phone":
      return Smartphone;
  }
}

export function stepTitle(id: StepId): string {
  switch (id) {
    case "house":
      return t("home.journey.house.title");
    case "home_location":
      return t("home.journey.home_location.title");
    case "zones":
      return t("home.journey.zones.title");
    case "ai":
      return t("home.journey.ai.title");
    case "secure_connection":
      return t("home.journey.secure_connection.title");
    case "phone":
      return t("home.journey.phone.title");
  }
}

export function stepWhy(id: StepId): string {
  switch (id) {
    case "house":
      return t("home.journey.house.why");
    case "home_location":
      return t("home.journey.home_location.why");
    case "zones":
      return t("home.journey.zones.why");
    case "ai":
      return t("home.journey.ai.why");
    case "secure_connection":
      return t("home.journey.secure_connection.why");
    case "phone":
      return t("home.journey.phone.why");
  }
}

export function stepAction(id: StepId): string {
  switch (id) {
    case "house":
      return t("home.journey.house.action");
    case "home_location":
      return t("home.journey.home_location.action");
    case "zones":
      return t("home.journey.zones.action");
    case "ai":
      return t("home.journey.ai.action");
    case "secure_connection":
      return t("home.journey.secure_connection.action");
    case "phone":
      return t("home.journey.phone.action");
  }
}
