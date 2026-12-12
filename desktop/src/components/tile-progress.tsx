import { cn } from "cn";

const TILES = 8;

type TileProgressProps = {
  value: number;
  total: number;
  working: boolean;
};

export function TileProgress({ value, total, working }: TileProgressProps) {
  const filled = total === 0 ? 0 : Math.min(TILES, Math.round((value / total) * TILES));

  return (
    <span className="inline-flex gap-[3px] align-middle" role="img" aria-label={`${value} of ${total}`}>
      {Array.from({ length: TILES }, (_, index) => (
        <span
          key={index}
          className={cn(
            "size-1.5 rounded-[1.5px] bg-current",
            index < filled ? "opacity-70" : "opacity-15",
            working &&
              index === filled &&
              "animate-[owc-cell_3s_ease-in-out_infinite] motion-reduce:animate-none",
          )}
        />
      ))}
    </span>
  );
}
