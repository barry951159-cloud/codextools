import type { UsageWindow } from "../../types/app";
import type { UiCopy } from "../accounts/types";
import { formatResetValue } from "../accounts/accountPresentation";
import { percent, remainingPercent, toProgressWidth } from "../../utils/usage";
import { formatFullDate } from "../../utils/dateFormatting";
import { formatResetShort, getAccountStatsCopy } from "./accountTokenStats";
function usedPercent(window: UsageWindow | null): number | null {
  if (!window || !Number.isFinite(window.usedPercent)) {
    return null;
  }
  return Math.max(0, Math.min(100, window.usedPercent));
}
export function UsageMeter({
  label,
  windowLabel,
  window,
  text,
  locale,
  className,
  valueMode = "used",
  remainingLabel,
}: {
  label: string;
  windowLabel: string;
  window: UsageWindow | null;
  text: UiCopy;
  locale: string;
  className?: string;
  valueMode?: "used" | "remaining";
  remainingLabel?: string;
}) {
  const value = usedPercent(window);
  const remaining = value === null ? null : remainingPercent(window);
  const showRemaining = valueMode === "remaining";
  const displayed = showRemaining ? remaining : value;
  const primary = percent(displayed);
  const remainingText = text.remainingSuffix(percent(remaining));
  const primaryLabel = showRemaining ? remainingText : text.usedSuffix(primary);
  // Derive the used caption from the rounded balance, keeping the bar precise.
  const used = remaining === null ? null : 100 - Math.round(remaining);
  const secondary = showRemaining
    ? remainingLabel ?? text.usedSuffix(percent(used))
    : remainingText;
  const tone =
    remaining !== null && remaining <= 0
      ? "danger"
      : remaining !== null && remaining < 15
        ? "warning"
        : "normal";
  const weekly = windowLabel === "1w";
  // When only the 5h window is reported, oneWeek also contains that window.
  const resetAt = weekly && window?.windowSeconds !== 7 * 24 * 60 * 60
    ? null
    : window?.resetAt;
  const reset = weekly
    ? formatResetValue(resetAt, locale, "")
    : formatResetShort(resetAt, locale);

  return (
    <div
      className={`usageMeter tone-${tone}${className ? ` ${className}` : ""}`}
    >
      <div className="usageMeterHead">
        <span title={label}>{label}</span>
        <strong title={primaryLabel} aria-label={primaryLabel}>{primary}</strong>
      </div>
      <div className="usageBar" aria-hidden="true">
        <span style={{ width: toProgressWidth(displayed) }} />
      </div>
      <div className="usageMeterFoot">
        <span>{secondary}</span>
        <span
          className="usageMeterReset"
          title={
            resetAt
              ? `${text.resetTime} · ${formatFullDate(resetAt, locale, text.emptyValue)}`
              : undefined
          }
        >
          {reset ? getAccountStatsCopy(locale).resetAt(reset) : windowLabel}
        </span>
      </div>
    </div>
  );
}
