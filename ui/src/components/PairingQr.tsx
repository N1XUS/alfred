// i18n: strict
// The pairing QR code shared by Settings › Phones (Alfred app pairing) and Settings › Remote access (browser
// sign-in link): always dark on a white card so phone cameras read it in dark mode too. `children` go under the code.
import { QRCode } from "@rivetjs/ui/qr-code";
import type { Content } from "@rivetjs/runtime/jsx-runtime";

export function PairingQr(props: { value: string; label: string; size?: number; children?: Content }) {
  return (
    <div class="flex flex-col items-center gap-3 self-stretch">
      <div class="rounded-2xl bg-white p-3">
        <QRCode value={props.value} size={props.size ?? 216} aria-label={props.label} />
      </div>
      {props.children}
    </div>
  );
}
