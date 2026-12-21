# First run

1. Open the address the installer printed, for example `http://alfred.local:8123`.
2. Pick your language. On a plain `http://` address Alfred then suggests a **secure connection**: download the hub's security certificate, trust it on this device (steps for iPhone, Mac, Android, Windows and Linux are shown), then **Continue securely**. Setup goes on at the `https://` address where you left off; passwords and the setup code are asked again. If the browser warns that the connection is not private, the certificate is not trusted yet: press Back and finish the steps. Recommended (location, microphone and notifications need it) but not required: **Skip for now** goes on over `http://`.
3. Choose **Set up a new home** or **Restore from a backup**.
4. Create the owner account. From another device Alfred asks for a setup code; get it on the hub:

   ```bash
   sudo -u alfred alfred setup-code
   ```

5. Set where home is. Sunrise, weather and "nobody is home" depend on it. Without a secure connection, paste coordinates or a map link into Latitude, or go back to the secure connection step from there.
6. Answer the interview: floors, rooms, heating. Type it in your own words if you prefer ("two floors, three bedrooms upstairs, gas boiler with radiators"). The house is drawn as you answer.
7. Add the devices Alfred found and put each in its room. Nothing is added without a tap.
8. Pick from the suggested automations, or skip.

You can skip any step and come back later.

## Afterwards

- **Assistant:** Settings → Assistant. Add a Claude or OpenAI key, or the address of an Ollama server. Cloud providers bill you for use; the same page shows the cost so far and takes a monthly limit. Read [what is sent](privacy.md#the-assistant) first.
- **Voice commands:** Settings → Voice. English or Ukrainian, works without internet after one download. Typed commands work without internet in every interface language.
- **Family:** Settings → Users → Add makes a link or QR code to join.
- **Phone:** open Alfred in the phone's browser and add it to the home screen. There is also an [iPhone app](../../apps/ios/README.md) that you build yourself.
- **Microphone and "use my location"** need a secure address: Settings → System → Secure access.
- **Backups:** turn on the nightly one now, see [Backups and updates](backups-and-updates.md).
- **Coming from Home Assistant:** Settings → Import takes your automations, scripts and scenes.
