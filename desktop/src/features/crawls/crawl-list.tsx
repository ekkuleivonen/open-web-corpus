import { Notice } from "@/components/layout/page";
import { Badge } from "@/components/ui/badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import type { CrawlState } from "@/lib/control";
import { useCrawls } from "./queries";

const numberFormat = new Intl.NumberFormat("en");

const stateBadge: Record<CrawlState, "success" | "warning" | "info" | "secondary"> = {
  crawling: "info",
  waiting: "warning",
  paused: "warning",
  done: "success",
};

export function CrawlList() {
  const crawls = useCrawls();

  if (crawls.isPending) return null;
  if (crawls.data?.length === 0) return <Notice>You have not asked for any crawls yet.</Notice>;

  return (
    <div className="rounded-xl border bg-card shadow-xs/5">
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Pattern</TableHead>
            <TableHead>State</TableHead>
            <TableHead className="text-right">Captured</TableHead>
            <TableHead className="text-right">Pending</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {crawls.data?.map((crawl) => (
            <TableRow key={crawl.id}>
              <TableCell className="max-w-72">
                <div className="truncate font-mono text-xs">{crawl.pattern}</div>
                <div className="text-xs text-muted-foreground">
                  {crawl.site}
                  {crawl.limit !== null && ` · up to ${numberFormat.format(crawl.limit)} pages`}
                </div>
              </TableCell>
              <TableCell className="max-w-56">
                <Badge variant={stateBadge[crawl.state]}>{crawl.state}</Badge>
                {crawl.reason && <div className="mt-1 truncate text-xs text-muted-foreground">{crawl.reason}</div>}
              </TableCell>
              <TableCell className="text-right font-mono text-xs tabular-nums">
                {numberFormat.format(crawl.captured)}
              </TableCell>
              <TableCell className="text-right font-mono text-xs tabular-nums">
                {numberFormat.format(crawl.pending)}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </div>
  );
}
