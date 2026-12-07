// Entity / area icon resolution. Icons are lucide data (rendered with `<Icon icon={…} />` from @rivetjs/kit/icon).
import {
  Activity,
  AirVent,
  Armchair,
  Bath,
  Battery,
  BatteryLow,
  Bed,
  Bell,
  BellRing,
  Blinds,
  Bot,
  Box,
  Briefcase,
  Building2,
  Calendar,
  CalendarClock,
  CalendarDays,
  Camera,
  Car,
  CircleArrowUp,
  CircleDot,
  Clapperboard,
  Clock,
  Cloud,
  CloudRain,
  CloudSun,
  CookingPot,
  Cpu,
  DoorClosed,
  DoorOpen,
  Droplet,
  Droplets,
  Eye,
  Fan,
  Fence,
  Flame,
  Footprints,
  Gauge,
  Hash,
  Heater,
  House,
  Image,
  Lamp,
  LampCeiling,
  LampDesk,
  LampFloor,
  Laptop,
  Leaf,
  Lightbulb,
  ListChecks,
  ListTodo,
  Lock,
  LockOpen,
  MapPin,
  Monitor,
  Moon,
  Music,
  Plug,
  Power,
  Radio,
  Refrigerator,
  Router,
  ScrollText,
  ShieldAlert,
  ShieldCheck,
  ShieldOff,
  ShowerHead,
  Siren,
  Smartphone,
  Snowflake,
  Sofa,
  Speaker,
  Sprout,
  Sun,
  Thermometer,
  Timer,
  ToggleRight,
  Trees,
  Tv,
  Type,
  User,
  Warehouse,
  WashingMachine,
  Wifi,
  Wind,
  Workflow,
  Zap,
} from "lucide";
import type { State } from "../api/types.ts";

export type IconData = typeof House;

/** Names accepted in `attributes.icon`, registry `icon` and area `icon` ("mdi:" / "lucide:" prefixes ignored). */
export const NAMED_ICONS: Record<string, IconData> = {
  activity: Activity,
  "air-vent": AirVent,
  armchair: Armchair,
  bath: Bath,
  battery: Battery,
  bed: Bed,
  bell: Bell,
  blinds: Blinds,
  bot: Bot,
  box: Box,
  briefcase: Briefcase,
  building: Building2,
  camera: Camera,
  car: Car,
  cloud: Cloud,
  "cooking-pot": CookingPot,
  kitchen: CookingPot,
  cpu: Cpu,
  door: DoorClosed,
  "door-open": DoorOpen,
  droplet: Droplet,
  water: Droplets,
  eye: Eye,
  fan: Fan,
  fence: Fence,
  flame: Flame,
  fire: Flame,
  garage: Warehouse,
  garden: Trees,
  gauge: Gauge,
  heater: Heater,
  home: House,
  house: House,
  lamp: Lamp,
  "lamp-ceiling": LampCeiling,
  "lamp-desk": LampDesk,
  "lamp-floor": LampFloor,
  laptop: Laptop,
  leaf: Leaf,
  lightbulb: Lightbulb,
  light: Lightbulb,
  lock: Lock,
  "map-pin": MapPin,
  monitor: Monitor,
  moon: Moon,
  music: Music,
  office: Briefcase,
  plug: Plug,
  power: Power,
  radio: Radio,
  fridge: Refrigerator,
  refrigerator: Refrigerator,
  router: Router,
  shower: ShowerHead,
  siren: Siren,
  smartphone: Smartphone,
  snowflake: Snowflake,
  sofa: Sofa,
  "living-room": Sofa,
  bedroom: Bed,
  bathroom: Bath,
  speaker: Speaker,
  sprout: Sprout,
  sun: Sun,
  thermometer: Thermometer,
  temperature: Thermometer,
  tv: Tv,
  television: Tv,
  user: User,
  "washing-machine": WashingMachine,
  wifi: Wifi,
  wind: Wind,
  zap: Zap,
  flash: Zap,
};

export function namedIcon(name: string | null | undefined): IconData | undefined {
  if (!name) return undefined;
  const key = name
    .replace(/^(mdi|lucide|hass):/, "")
    .toLowerCase()
    .replace(/_/g, "-");
  return NAMED_ICONS[key] ?? NAMED_ICONS[key.replace(/-outline$|-variant$/, "")];
}

const SENSOR_CLASS: Record<string, IconData> = {
  temperature: Thermometer,
  humidity: Droplets,
  moisture: Droplets,
  battery: Battery,
  power: Zap,
  energy: Zap,
  voltage: Zap,
  current: Zap,
  illuminance: Sun,
  pressure: Gauge,
  co2: Cloud,
  pm25: Wind,
  signal_strength: Wifi,
  wind_speed: Wind,
  precipitation: CloudRain,
};

const BINARY_CLASS: Record<string, [IconData, IconData]> = {
  door: [DoorOpen, DoorClosed],
  garage_door: [DoorOpen, DoorClosed],
  window: [Blinds, Blinds],
  motion: [Footprints, Footprints],
  occupancy: [User, User],
  presence: [House, House],
  smoke: [Flame, Flame],
  moisture: [Droplets, Droplets],
  battery: [BatteryLow, Battery],
  connectivity: [Wifi, Wifi],
  plug: [Plug, Plug],
  lock: [LockOpen, Lock],
};

const DOMAIN_ICONS: Record<string, IconData> = {
  light: Lightbulb,
  switch: ToggleRight,
  input_boolean: ToggleRight,
  fan: Fan,
  cover: Blinds,
  climate: Thermometer,
  lock: Lock,
  media_player: Tv,
  sensor: Activity,
  binary_sensor: CircleDot,
  button: CircleDot,
  number: Hash,
  input_number: Hash,
  select: ListChecks,
  input_select: ListChecks,
  scene: Clapperboard,
  script: ScrollText,
  automation: Workflow,
  camera: Camera,
  weather: CloudSun,
  sun: Sun,
  person: User,
  device_tracker: MapPin,
  siren: Siren,
  timer: Timer,
  schedule: CalendarClock,
  alarm_control_panel: ShieldCheck,
  todo: ListTodo,
  calendar: CalendarDays,
  vacuum: Bot,
  notify: Bell,
  humidifier: Droplets,
  water_heater: Flame,
  lawn_mower: Sprout,
  event: BellRing,
  image: Image,
  valve: Droplet,
  update: CircleArrowUp,
  text: Type,
  date: Calendar,
  time: Clock,
  datetime: CalendarClock,
  input_datetime: CalendarClock,
  input_text: Type,
  counter: Hash,
};

export function domainIcon(domain: string): IconData {
  return DOMAIN_ICONS[domain] ?? Box;
}

/** Best icon for an entity: registry override, attribute icon, device class, domain. */
export function entityIcon(entityId: string, st: State | undefined, override?: string | null): IconData {
  const named = namedIcon(override) ?? namedIcon(st?.attributes.icon);
  if (named) return named;
  const domain = entityId.split(".")[0];
  const dc = st?.attributes.device_class ?? "";
  if (domain === "sensor" && SENSOR_CLASS[dc]) return SENSOR_CLASS[dc];
  if (domain === "binary_sensor" && BINARY_CLASS[dc]) return BINARY_CLASS[dc][st?.state === "on" ? 0 : 1];
  if (domain === "lock") return st?.state === "unlocked" ? LockOpen : Lock;
  if (domain === "alarm_control_panel") return st?.state === "disarmed" ? ShieldOff : st?.state === "triggered" || st?.state === "pending" ? ShieldAlert : ShieldCheck;
  if (domain === "sun") return st?.state === "below_horizon" ? Moon : Sun;
  if (domain === "media_player" && st?.attributes.device_class === "speaker") return Speaker;
  return domainIcon(domain);
}

export function areaIcon(name: string | null | undefined, areaName = ""): IconData {
  return namedIcon(name) ?? namedIcon(areaName.toLowerCase().replace(/\s+/g, "-")) ?? guessAreaIcon(areaName);
}

function guessAreaIcon(name: string): IconData {
  const n = name.toLowerCase();
  if (n.includes("kitchen")) return CookingPot;
  if (n.includes("bed")) return Bed;
  if (n.includes("bath")) return Bath;
  if (n.includes("living") || n.includes("lounge")) return Sofa;
  if (n.includes("office") || n.includes("study")) return Briefcase;
  if (n.includes("garage")) return Warehouse;
  if (n.includes("garden") || n.includes("yard") || n.includes("outside")) return Trees;
  return House;
}
