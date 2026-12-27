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
import type { Amounts, Contribution, Limits, Edit } from "@/lib/control";
import { amount } from "@/lib/text";

const fields = [
  { key: "cpu_millicores", label: "CPU", unit: "cores", scale: 1000, step: 0.25 },
  { key: "memory_bytes", label: "Memory", unit: "GiB", scale: 2 ** 30, step: 0.5 },
  { key: "disk_bytes", label: "Storage", unit: "GiB", scale: 2 ** 30, step: 1 },
] as const;

type FieldKey = (typeof fields)[number]["key"];

function units(field: (typeof fields)[number], value?: number | null) {
  if (value == null || value <= 0 || value >= field.scale) return field;
  if (field.key === "cpu_millicores") return { scale: 1, unit: "millicores", step: 1 };
  return value >= 2 ** 20 ? { scale: 2 ** 20, unit: "MiB", step: 1 } : { scale: 1, unit: "bytes", step: 1 };
}

function quantize(value: number, scale: number, step: number) {
  if (step >= 1) return Math.floor(value / scale);
  return Math.max(step, Math.floor(value / scale / step) * step);
}

function initialValues(recommended: Contribution, limits: Limits): Record<FieldKey, string> {
  const result = {} as Record<FieldKey, string>;
  for (const field of fields) {
    const value = limits[field.key] ?? recommended[field.key];
    const { scale, step } = units(field, value);
    result[field.key] = value == null ? "" : String(quantize(value, scale, step));
  }
  return result;
}

type Props = { name: string; recommended: Contribution; maximum: Amounts; limits: Limits; save: (limits: Limits) => void };

export function confirmedLimits(limits: Limits, recommended: Contribution): Limits {
  if (limits.disk_bytes != null || recommended.disk_bytes == null) return limits;
  return { ...limits, disk_bytes: recommended.disk_bytes };
}

export function editedLimits(form: FormData, recommended: Contribution, maximum: Amounts, saved: Limits = {}) {
  const next: Limits = {};
  for (const field of fields) {
    const { key } = field;
    const { scale, step } = units(field, saved[key] ?? recommended[key]);
    const amount = form.get(key);
    const half = recommended[key];
    const max = maximum[key];
    const previous = saved[key];
    if (previous != null && amount === String(quantize(previous, scale, step))) {
      next[key] = previous;
      continue;
    }
    if (amount === null || amount === "") continue;
    if (half != null && Number(amount) === quantize(half, scale, step)) {
      if (key === "disk_bytes") next[key] = half;
      continue;
    }
    const everything = key === "memory_bytes" && max != null && Number(amount) === quantize(max, scale, step);
    next[key] = everything ? max : Math.round(Number(amount) * scale);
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
  maximum,
  storedBytes = 0,
  limits,
  save,
  cancel,
}: Omit<Props, "save"> & { storedBytes?: number; save?: Props["save"]; cancel: () => void }) {
  const [reset, setReset] = useState(false);
  const [values, setValues] = useState<Record<FieldKey, string>>(() => initialValues(recommended, limits));
  return (
    <Dialog open onOpenChange={(next) => !next && cancel()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Edit contribution to {name}</DialogTitle>
          <DialogDescription>
            Half is recommended. Offering everything can slow down other programs or fill the disk. OWC never uses
            more memory or storage than is free.
          </DialogDescription>
        </DialogHeader>
        <form
          className="space-y-4"
          onSubmit={(event) => {
            event.preventDefault();
            save?.(editedLimits(new FormData(event.currentTarget), recommended, maximum, reset ? {} : limits));
          }}
        >
          {fields.map((field) => (
            <Amount
              key={field.key}
              field={field}
              recommended={recommended[field.key]}
              maximum={maximum[field.key]}
              limit={reset ? undefined : limits[field.key]}
              value={values[field.key]}
              onChange={(next) => setValues((current) => ({ ...current, [field.key]: next }))}
            />
          ))}
          {storedBytes > 0 && (
            <p className="text-xs text-muted-foreground">
              Storage includes{" "}
              {amount("disk_bytes", storedBytes)} already stored.
              Lowering it won’t delete data.
            </p>
          )}
          {!save && <p role="status">Wait for a fresh reply before saving.</p>}
          <DialogFooter>
            <Button
              className="mr-auto"
              variant="link"
              type="button"
              onClick={() => {
                setReset(true);
                setValues(initialValues(recommended, {}));
              }}
            >
              Restore recommendations
            </Button>
            <Button variant="outline" type="button" onClick={cancel}>
              Cancel
            </Button>
            <Button disabled={!save}>Save changes</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function Amount({
  field,
  recommended,
  maximum,
  limit,
  value,
  onChange,
}: {
  field: (typeof fields)[number];
  recommended: number | null;
  maximum: number | null;
  limit?: number | null;
  value: string;
  onChange: (value: string) => void;
}) {
  const { key, label } = field;
  const { unit, scale, step } = units(field, limit ?? recommended);
  const max =
    maximum == null && limit == null
      ? undefined
      : quantize(Math.max(maximum ?? 0, limit ?? 0), scale, step);
  const half = recommended == null ? "" : `Recommended ${quantize(recommended, scale, step).toLocaleString()} · `;
  return (
    <div className="space-y-1.5 text-sm">
      <label className="flex items-baseline justify-between gap-3 font-medium" htmlFor={key}>
        {label}
        <span className="text-xs font-normal text-muted-foreground">
          {max == null ? "Could not be measured" : `${half}Up to ${max.toLocaleString()} ${unit}`}
        </span>
      </label>
      <div className="grid grid-cols-[1fr_7rem_5rem] items-center gap-3">
        {max == null ? (
          <span />
        ) : (
          <input
            className="w-full accent-primary"
            aria-label={`${label} in ${unit}`}
            type="range"
            min={step}
            max={max}
            step={step}
            value={Number(value)}
            onChange={(e) => onChange(e.target.value)}
          />
        )}
        <Input
          id={key}
          name={key}
          type="number"
          required={max != null}
          min={step}
          max={max ?? Math.floor(Number.MAX_SAFE_INTEGER / scale)}
          step={step}
          value={value}
          onChange={(e) => onChange(e.target.value)}
        />
        <span className="text-xs text-muted-foreground">{unit}</span>
      </div>
      {key === "cpu_millicores" && (
        <p className="text-xs text-muted-foreground">
          Sets how many pages are fetched at once and how much work this computer is given. It isn’t a cap: building
          tables can use every core.
        </p>
      )}
    </div>
  );
}
