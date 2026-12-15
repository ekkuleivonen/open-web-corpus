import { createContext, useContext } from "react";
import { copyText } from "@/lib/native";

const date = { day: "numeric", month: "short", year: "numeric" } as const;
const clock = { hour: "2-digit", minute: "2-digit", second: "2-digit" } as const;
const local = new Intl.DateTimeFormat("en-GB", { ...date, ...clock, timeZoneName: "short" });
const precise = new Intl.DateTimeFormat("en-GB", { ...date, ...clock, fractionalSecondDigits: 3, timeZoneName: "short" });
const started = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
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

export function Timestamp({ value, now, short }: { value: string; now?: number; short?: boolean }) {
  const at = Date.parse(value);
  const fraction = value.match(/\.\d+/)?.[0] ?? "";
  const title = local.formatToParts(at).map((part) => part.type === "second" ? part.value + fraction : part.value).join("");
  return (
    <time dateTime={value} title={title} className="font-sans tabular-nums break-normal">
      {now !== undefined ? relativeTime((at - now) / 1000) : (short ? started : local).format(at)}
    </time>
  );
}

export function axisTime(first: number, span: number) {
  if (new Date(first).toDateString() !== new Date(first + span).toDateString()) return started;
  if (span < 1000) return milliseconds;
  return span < 600000 ? seconds : hours;
}

export function intervalLabel(start: number, width: number) {
  const title = precise.formatRange(start, start + width);
  return { title, text: width < 1000 ? title : local.formatRange(start, start + width) };
}

export const PeerNames = createContext<(id: string) => string | undefined>(() => undefined);

export function PeerId({ peer, yours }: { peer: string; yours: boolean }) {
  const name = useContext(PeerNames)(peer);
  return (
    <span className="inline-flex flex-wrap items-center gap-x-1.5 gap-y-0.5">
      {yours && name && <span>{name}</span>}
      <button className="font-mono hover:underline" title={`Copy peer ID: ${peer}`} onClick={() => copyText(peer)}>
        {peer.slice(0, 8)}…
      </button>
      {yours && <span className="rounded bg-info/10 px-1.5 font-sans text-[10px] font-medium text-info-foreground" title="A peer in your fleet">Yours</span>}
    </span>
  );
}
