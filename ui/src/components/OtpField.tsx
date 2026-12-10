// i18n: strict
// 6-digit authenticator code input (two groups of three), used by sign-in and the
// two-factor settings dialogs.
import { signal, type Signal } from "@rivetjs/reactivity";
import { clientEffect } from "@rivetjs/runtime/dom";
import { InputOTP, REGEXP_ONLY_DIGITS } from "@rivetjs/ui/input-otp";
import { FIELD } from "./common.tsx";

export function OtpField(props: {
  value: Signal<string>;
  label: string;
  /** Runs once all 6 digits are entered (e.g. submit). */
  onComplete?: (code: string) => void;
  isDisabled?: boolean;
  isInvalid?: boolean;
  autoFocus?: boolean;
}) {
  const input = signal<HTMLInputElement | undefined>(undefined);
  // `autoFocus` alone loses to the overlay / view focus handling. Focus once mounted, and
  // again when re-enabled empty (after a wrong code the field is disabled while checking).
  clientEffect(() => {
    const el = input();
    if (el && props.autoFocus && !props.isDisabled && props.value() === "") requestAnimationFrame(() => el.focus());
  });
  return (
    <div class="flex flex-col gap-2">
      <span class="text-sm font-medium">{props.label}</span>
      <InputOTP
        dir="ltr"
        maxLength={6}
        pattern={REGEXP_ONLY_DIGITS}
        value={props.value}
        autoComplete="one-time-code"
        aria-label={props.label}
        variant={FIELD}
        ref={(el: HTMLInputElement) => input.set(el)}
        isDisabled={props.isDisabled}
        isInvalid={props.isInvalid}
        onComplete={(code: string) => {
          props.value.set(code);
          props.onComplete?.(code);
        }}
      >
        <InputOTP.Group>
          <InputOTP.Slot index={0} />
          <InputOTP.Slot index={1} />
          <InputOTP.Slot index={2} />
        </InputOTP.Group>
        <InputOTP.Separator />
        <InputOTP.Group>
          <InputOTP.Slot index={3} />
          <InputOTP.Slot index={4} />
          <InputOTP.Slot index={5} />
        </InputOTP.Group>
      </InputOTP>
    </div>
  );
}
