const date = { day: "numeric", month: "short", year: "numeric" } as const;
const clock = { hour: "2-digit", minute: "2-digit", second: "2-digit" } as const;
const local = new Intl.DateTimeFormat("en-GB", { ...date, ...clock, timeZoneName: "short" });
const timeOnly = new Intl.DateTimeFormat("en-GB", { ...clock, timeZoneName: "short" });
const precise = new Intl.DateTimeFormat("en-GB", { ...date, ...clock, fractionalSecondDigits: 3, timeZoneName: "short" });
const brief = { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" } as const;
const shortDate = new Intl.DateTimeFormat("en-GB", { ...brief, timeZoneName: "short" });
const dayAndTime = new Intl.DateTimeFormat("en-GB", brief);
const hours = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit" });
const seconds = new Intl.DateTimeFormat("en-GB", clock);
const milliseconds = new Intl.DateTimeFormat("en-GB", { ...clock, fractionalSecondDigits: 3 });
const relative = new Intl.RelativeTimeFormat("en-GB", { style: "short" });

function relativeTime(seconds: number) {
  if (Math.abs(seconds) < 5) return "just now";
  if (Math.abs(seconds) < 60) return relative.format(Math.trunc(seconds), "second");
  if (Math.abs(seconds) < 3600) return relative.format(Math.trunc(seconds / 60), "minute");
  if (Math.abs(seconds) < 86400) return relative.format(Math.trunc(seconds / 3600), "hour");
  return relative.format(Math.trunc(seconds / 86400), "day");
}

function keepZone(text: string) {
  return text.replace(/(:\d\d(?:\.\d+)?)\s+(?=[A-Z])/g, "$1\u00a0");
}

export function Timestamp({ value, now, short, exact }: { value: string; now?: number; short?: boolean; exact?: boolean }) {
  const at = Date.parse(value);
  if (!Number.isFinite(at)) return <span>{value}</span>;
  const fraction = value.match(/\.\d+/)?.[0] ?? "";
  const withFraction = (format: Intl.DateTimeFormat) => format.formatToParts(at)
    .map((part) => part.type === "second" ? part.value + fraction : part.value).join("");
  const title = withFraction(local);
  const text = exact ? (short ? withFraction(timeOnly) : title) : (short ? shortDate : local).format(at);
  return (
    <time dateTime={value} title={title} className="type-telemetry text-[11px] break-normal">
      {now !== undefined ? relativeTime((at - now) / 1000) : keepZone(text)}
    </time>
  );
}

export function axisTime(first: number, span: number) {
  if (new Date(first).toDateString() !== new Date(first + span).toDateString()) return dayAndTime;
  if (span < 1000) return milliseconds;
  return span < 600000 ? seconds : hours;
}

export function intervalLabel(start: number, width: number) {
  const title = precise.formatRange(start, start + width);
  return { title, text: keepZone(width < 1000 ? title : local.formatRange(start, start + width)) };
}
