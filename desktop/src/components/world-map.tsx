import { cn } from "cn";
import world from "@/features/network/world.json";
import { formatNumber } from "@/lib/text";
import { tilePath } from "@/lib/tiles";

const worldCountries = world as unknown as Record<string, [continent: string, tiles: number[]]>;
const columns = 100;
const pitch = 7;
const shades = [0.32, 0.52, 0.74, 0.96];

function squares(tiles: number[], size: number) {
  const inset = (5 - size) / 2;
  return tiles
    .map((tile) => tilePath((tile % columns) * pitch + inset, Math.floor(tile / columns) * pitch + inset, size))
    .join("");
}

const tiledCountries = Object.entries(worldCountries)
  .filter(([, [, tiles]]) => tiles.length)
  .sort(([, [, a]], [, [, b]]) => b.length - a.length)
  .map(([id, [continent, tiles]]) => ({
    id,
    continent,
    tiles: squares(tiles, 5),
    target: squares(tiles, tiles.length === 1 ? 11 : pitch),
  }));

const regions = new Intl.DisplayNames("en-GB", { type: "region" });

export function isKnownCountryCode(code: string): boolean {
  return Object.prototype.hasOwnProperty.call(worldCountries, code) && worldCountries[code][1].length > 0;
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
  legendNoDataLabel = "Faint: no reading",
  legendZeroLabel = "Outlined: zero",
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
  const level = (value: number | null | undefined) =>
    value == null ? null : value > 0 && maximum ? Math.ceil(shades.length * Math.sqrt(value / maximum)) : 0;
  const byContinent = groupBy === "continent";
  const label = ariaLabel ?? (byContinent ? "World map by continent" : "World map by country");

  return (
    <>
      <svg
        className={cn("mx-auto block h-[clamp(14rem,43vh,32rem)] w-full", className)}
        viewBox="0 7 698 292"
        role="img"
        aria-label={label}
      >
        {tiledCountries.map(({ id, continent, tiles, target }) => {
          const key = byContinent ? continent : id;
          const value = entries.get(key);
          const active = Boolean(selected) && key === selected;
          const clickable = value !== undefined && Boolean(onSelect);
          const shade = level(value);
          return (
            <g
              key={id}
              data-country={id}
              data-region={key}
              data-shade={shade ?? "none"}
              data-selected={active}
              className={cn(
                active ? "text-info-foreground" : "text-foreground",
                clickable && "cursor-pointer hover:text-info-foreground",
              )}
              onClick={clickable ? () => onSelect?.(key) : undefined}
            >
              <title>
                {formatLabel(key)} · {value === undefined ? noDataLabel : formatValue(value)}
              </title>
              <path d={target} fill="transparent" />
              {shade === 0 ? (
                <path d={tiles} fill="none" stroke="currentColor" strokeWidth="0.8" opacity="0.6" />
              ) : (
                <path d={tiles} fill="currentColor" opacity={shade === null ? 0.1 : shades[shade - 1]} />
              )}
            </g>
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
            <span className="size-[7px] rounded-[1px] border border-foreground/60" />
            {shades.map((opacity) => (
              <span key={opacity} className="size-[7px] rounded-[1px] bg-foreground" style={{ opacity }} />
            ))}
            {formatValue(maximum)}
          </span>
        )}
      </div>
    </>
  );
}
