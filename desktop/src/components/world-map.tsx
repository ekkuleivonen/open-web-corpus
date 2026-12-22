import { cn } from "cn";
import world from "@/features/network/world.json";
import { formatNumber } from "@/lib/text";

export const worldCountries: Record<string, string[]> = world;

const regions = new Intl.DisplayNames("en-GB", { type: "region" });

export function isKnownCountryCode(code: string): boolean {
  return Object.prototype.hasOwnProperty.call(worldCountries, code) && Boolean(worldCountries[code]?.[1]);
}

export function regionName(code: string): string {
  if (!code) return "";
  if (code.length === 2) {
    try {
      return regions.of(code) ?? code;
    } catch {
      return code;
    }
  }
  return code;
}

export type WorldMapProps = {
  values: ReadonlyMap<string, number | null> | Record<string, number | null>;
  groupBy?: "country" | "continent";
  selected?: string;
  onSelect?: (key: string) => void;
  formatValue?: (value: number | null) => string;
  formatLabel?: (key: string) => string;
  noDataLabel?: string;
  legendNoDataLabel?: string;
  legendZeroLabel?: string;
  legendEmptyLabel?: string;
  legendNoAmountsLabel?: string;
  ariaLabel?: string;
  className?: string;
};

function toMap(values: WorldMapProps["values"]): Map<string, number | null> {
  if (values instanceof Map) return new Map(values);
  return new Map(Object.entries(values));
}

export function WorldMap({
  values,
  groupBy = "country",
  selected = "",
  onSelect,
  formatValue = (value) => (value === null ? "Unknown" : formatNumber(value)),
  formatLabel = regionName,
  noDataLabel = "No data",
  legendNoDataLabel = "Grey: no reading",
  legendZeroLabel = "Blue: zero",
  legendEmptyLabel = "No mapped countries",
  legendNoAmountsLabel = "No known values",
  ariaLabel,
  className,
}: WorldMapProps) {
  const entries = toMap(values);
  const maximum = Math.max(
    0,
    ...[...entries.values()].map((value) => (value !== null && Number.isFinite(value) ? Math.max(0, value) : 0)),
  );
  const tint = (value: number) =>
    `color-mix(in srgb, var(--info-foreground) ${22 + 78 * (maximum ? Math.max(0, value) / maximum : 0)}%, var(--background))`;
  const byContinent = groupBy === "continent";
  const label = ariaLabel ?? (byContinent ? "World map by continent" : "World map by country");

  return (
    <>
      <svg
        className={cn("mx-auto block h-[clamp(14rem,43vh,32rem)] w-full", className)}
        viewBox="0 0 2000 1060"
        role="img"
        aria-label={label}
      >
        {Object.entries(worldCountries).map(([id, [continent, path]]) => {
          if (!path) return null;
          const key = byContinent ? continent : id;
          const value = entries.get(key);
          const active = Boolean(selected) && key === selected;
          const clickable = value !== undefined && Boolean(onSelect);
          return (
            <path
              key={id}
              data-country={id}
              data-region={key}
              d={path}
              fillRule="evenodd"
              fill={value == null ? "color-mix(in srgb, var(--foreground) 11%, var(--background))" : tint(value)}
              stroke={active ? "var(--foreground)" : "var(--background)"}
              strokeWidth={active ? 4 : 1.6}
              className={clickable ? "cursor-pointer hover:stroke-foreground" : undefined}
              onClick={clickable ? () => onSelect?.(key) : undefined}
            >
              <title>
                {formatLabel(key)} · {value === undefined ? noDataLabel : formatValue(value)}
              </title>
            </path>
          );
        })}
      </svg>
      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] leading-relaxed text-muted-foreground">
        <span>{legendNoDataLabel}</span>
        {!entries.size ? (
          legendEmptyLabel
        ) : !maximum ? (
          [...entries.values()].some((n) => n === 0) ? (
            legendZeroLabel
          ) : (
            legendNoAmountsLabel
          )
        ) : (
          <span className="flex items-center gap-2">
            0
            <span
              className="h-2 w-24 rounded-xs"
              style={{ background: `linear-gradient(to right, ${tint(0)}, ${tint(maximum)})` }}
            />
            {formatValue(maximum)}
          </span>
        )}
      </div>
    </>
  );
}
