# First run

1. Open the address the installer printed, for example `http://alfred.local:8123`.
2. Pick your language, then **Set up a new home** or **Restore from a backup**.
3. Create the owner account. From another device Alfred asks for a setup code; get it on the hub:

   ```bash
   sudo alfred setup-code
   ```

4. Set where home is. Sunrise, weather and "nobody is home" depend on it.
5. Answer the interview: floors, rooms, heating. Type it in your own words if you prefer ("two floors, three bedrooms upstairs, gas boiler with radiators"). The house is drawn as you answer.
6. Add the devices Alfred found and put each in its room. Nothing is added without a tap.
7. Pick from the suggested automations, or skip.

You can skip any step and come back later.

## Afterwards

- **Assistant:** Settings → Assistant. Add a Claude or OpenAI key, or the address of an Ollama server. Cloud providers bill you for use; the same page shows the cost so far and takes a monthly limit. Read [what is sent](privacy.md#the-assistant) first.
- **Voice commands:** Settings → Voice. English or Ukrainian, works without internet after one download. Typed commands work without internet in every interface language except Hindi.
- **Family:** Settings → Users → Add makes a link or QR code to join.
- **Phone:** open Alfred in the phone's browser and add it to the home screen. There is also an [iPhone app](../../apps/ios/README.md) that you build yourself.
- **Microphone and "use my location"** need a secure address: Settings → System → Secure access.
- **Backups:** turn on the nightly one now, see [Backups and updates](backups-and-updates.md).
- **Coming from Home Assistant:** Settings → Import takes your automations, scripts and scenes.
