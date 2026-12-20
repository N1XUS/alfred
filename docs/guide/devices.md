# Add devices

**Add device** is on the home screen, under Integrations, and in search (⌘K or Ctrl K). Devices that announce themselves on your network are already listed under **Discovered**.

| You have | What to do |
|---|---|
| Hue, Shelly, WLED, ESPHome, Sonos, Cast, TVs… | Usually found on their own. Tap **Add**; some ask for a button press on the device |
| Kasa, Tapo, Yeelight, LIFX, Govee, WiZ | Add device, then **Scan network** |
| Tuya / Smart Life | Works without the cloud, but needs each device's local key: [Tuya](../tuya.md) |
| Zigbee | A Zigbee stick plus Zigbee2MQTT and an MQTT broker: [Zigbee](../zigbee.md) |
| Z-Wave | A Z-Wave stick plus Z-Wave JS: [Z-Wave](../zwave.md) |
| Matter | The Matter server on a 64-bit machine: [Matter](../matter.md) |
| Cameras | ONVIF, RTSP or Frigate: [Cameras](../cameras.md) |
| Something else | MQTT, REST, or a [plugin](../plugin-guide.md) |

## Nothing is found

- Hub and device must be on the same network. Guest Wi-Fi and separate networks for gadgets block discovery; adding by address often still works.
- Two routers in a row count as two networks.
- Settings → System → Repairs says so when discovery itself is off.
- In Docker, discovery needs `--network host`.

## Put it in a room

Give each device a room when you add it. Rooms are how Alfred understands "turn off the kitchen", and how devices appear in the 3D house.

## Replace a broken device

Add the new one first. Then open the old device and choose **Replace with…**: the new device takes over its name, room, history and automations. You see what moves before anything changes, and can undo it. Phones cannot be replaced this way. More: [Replace a device](../replace-device.md).
