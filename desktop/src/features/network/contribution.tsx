import { Cpu, HardDrive, MemoryStick } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import type { Contribution, Limits, Edit } from "@/lib/control";
import { amount } from "@/lib/text";

const fields = [
  { key: "cpu_millicores", label: "CPU", Icon: Cpu, unit: "millicores", scale: 1 },
  { key: "memory_bytes", label: "Memory", Icon: MemoryStick, unit: "MiB", scale: 2 ** 20 },
  { key: "disk_bytes", label: "Storage", Icon: HardDrive, unit: "GiB", scale: 2 ** 30 },
] as const;

function units(field: (typeof fields)[number], value?: number | null) {
  if (value == null || value <= 0 || value >= field.scale) return field;
  return value >= 2 ** 20 ? { scale: 2 ** 20, unit: "MiB" } : { scale: 1, unit: "bytes" };
}

type Props = { name: string; recommended: Contribution; limits: Limits; save: (limits: Limits) => void };

export function ContributionReview({ name, recommended, limits, save }: Props) {
  const [editing, edit] = useState(false);
  const custom = fields.some(({ key }) => limits[key] != null && limits[key] !== recommended[key]);
  return (
    <div className="space-y-3">
      <p>Help fetch and index public pages, answer queries, and store and share archives.</p>
      <details className="text-xs leading-relaxed text-muted-foreground">
        <summary className="cursor-default font-medium">What gets shared?</summary>
        <p className="mt-1">
          Members can pass on signed reports of your peer and fleet IDs, software version, contribution, IP country when known
          and OWC CPU, memory and storage usage. They can also see crawl activity and parts of
          your queries. They can keep copies of
          pages and headers, including cookies, even after you stop sharing.
        </p>
      </details>
      <div className="space-y-3 rounded-xl border bg-muted/30 p-4">
        <h2 className="font-semibold">
          Your {custom ? "contribution" : "recommended contribution"} to {name}
        </h2>
        <dl className="grid grid-cols-3 gap-2">
          {fields.map((field) => {
            const { key, label, Icon } = field;
            const value = limits[key] ?? recommended[key];
            const { unit, scale } = units(field, value);
            return (
              <div key={key}>
                <dt className="flex items-center gap-1 text-xs text-muted-foreground">
                  <Icon className="size-3.5" />
                  {label}
                </dt>
                <dd className="mt-1 text-[13px] font-medium tabular-nums">
                  {value == null ? "Unknown" : `${Math.floor(value / scale).toLocaleString()} ${unit}`}
                </dd>
              </div>
            );
          })}
        </dl>
        <div className="flex flex-wrap items-center justify-between gap-1 text-xs text-muted-foreground">
          {custom ? "Based on the limits you set for this computer." : "Based on this computer’s hardware."}
          <Button
            type="button"
            aria-haspopup="dialog"
            variant="link"
            size="xs"
            className="px-0"
            onClick={() => edit(true)}
          >
            Edit contribution
          </Button>
        </div>
      </div>
      <Dialog open={editing} onOpenChange={edit}>
        {editing && (
          <Editor
            recommended={recommended}
            limits={limits}
            name={name}
            save={(next) => {
              save(next);
              edit(false);
            }}
            cancel={() => edit(false)}
          />
        )}
      </Dialog>
    </div>
  );
}

export function confirmedLimits(limits: Limits, recommended: Contribution): Limits {
  if (limits.disk_bytes != null || recommended.disk_bytes == null) return limits;
  return { ...limits, disk_bytes: recommended.disk_bytes };
}

export function editedLimits(form: FormData, recommended: Contribution, saved: Limits = {}) {
  const next: Limits = {};
  for (const field of fields) {
    const { key } = field;
    const { scale } = units(field, saved[key] ?? recommended[key]);
    const amount = form.get(key);
    const max = recommended[key];
    const previous = saved[key];
    if (previous != null && amount === String(Math.floor(previous / scale))) {
      next[key] = previous;
      continue;
    }
    if (amount === null || amount === "") continue;
    if (max != null && (previous == null || previous <= max) && Number(amount) === Math.floor(max / scale)) {
      if (key === "disk_bytes") next[key] = max;
      continue;
    }
    next[key] = Number(amount) * scale;
  }
  return next;
}

export function changes(saved: Limits, next: Limits): Edit {
  const edit = {} as Edit;
  for (const { key } of fields) {
    const amount = next[key];
    edit[key] =
      (saved[key] ?? null) === (amount ?? null) ? "Keep" : amount == null ? "Recommended" : { At: amount };
  }
  return edit;
}

export function Editor({
  name,
  recommended,
  storedBytes = 0,
  limits,
  save,
  cancel,
}: Omit<Props, "save"> & { storedBytes?: number; save?: Props["save"]; cancel: () => void }) {
  const [reset, restore] = useState(0);
  return (
    <DialogContent>
      <DialogHeader>
        <DialogTitle>Edit contribution to {name}</DialogTitle>
        <DialogDescription>
          Each limit must be greater than zero. Limits are not reservations. OWC uses less when fewer resources are available. One core is 1,000
          millicores.
        </DialogDescription>
      </DialogHeader>
      <form
        className="space-y-4"
        onSubmit={(event) => {
          event.preventDefault();
          save?.(editedLimits(new FormData(event.currentTarget), recommended, reset ? {} : limits));
        }}
      >
        {fields.map((field) => (
          <Amount
            key={`${field.key}:${reset}`}
            field={field}
            recommended={recommended[field.key]}
            limit={reset ? undefined : limits[field.key]}
          />
        ))}
        {storedBytes > 0 && (
          <p className="text-xs text-muted-foreground">
            The storage limit includes{" "}
            {amount("disk_bytes", storedBytes)} already stored.
            Lowering it won’t delete data.
          </p>
        )}
        {!save && <p role="status">Wait for a fresh reply before saving.</p>}
        <DialogFooter>
          <Button className="mr-auto" variant="link" type="button" onClick={() => restore(reset + 1)}>
            Restore recommendations
          </Button>
          <Button variant="outline" type="button" onClick={cancel}>
            Cancel
          </Button>
          <Button disabled={!save}>Save changes</Button>
        </DialogFooter>
      </form>
    </DialogContent>
  );
}

function Amount({
  field,
  recommended,
  limit,
}: {
  field: (typeof fields)[number];
  recommended: number | null;
  limit?: number | null;
}) {
  const { key, label } = field;
  const { unit, scale } = units(field, limit ?? recommended);
  const max =
    recommended == null && limit == null ? undefined : Math.floor(Math.max(recommended ?? 0, limit ?? 0) / scale);
  const [value, setValue] = useState(String(limit == null ? (max ?? "") : Math.floor(limit / scale)));
  return (
    <div className="space-y-1.5 text-sm">
      <label className="flex items-baseline justify-between gap-3 font-medium" htmlFor={key}>
        {label}
        <span className="text-xs font-normal text-muted-foreground">
          {max == null ? "Recommendation unavailable" : `Up to ${max.toLocaleString()} ${unit}`}
        </span>
      </label>
      <div className="grid grid-cols-[1fr_7rem_5rem] items-center gap-3">
        {max == null ? (
          <span />
        ) : (
          <input
            className="w-full accent-primary"
            aria-label={`${label} limit in ${unit}`}
            type="range"
            min={1}
            max={max}
            step={1}
            value={Number(value)}
            onChange={(e) => setValue(e.target.value)}
          />
        )}
        <Input
          id={key}
          name={key}
          type="number"
          required={max != null}
          min={1}
          max={max ?? Math.floor(Number.MAX_SAFE_INTEGER / scale)}
          step={1}
          value={value}
          onChange={(e) => setValue(e.target.value)}
        />
        <span className="text-xs text-muted-foreground">{unit}</span>
      </div>
    </div>
  );
}
