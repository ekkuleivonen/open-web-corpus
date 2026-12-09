import type {
  AccessRequest,
  CrawlRequest,
  Membership,
  NetworkEntry,
  OwnPeer,
  QueryResult,
  Removal,
  TableInfo,
} from "../types";
import tables from "./tables.json";

export const sampleTables: TableInfo[] = tables;

export const sampleMembership: Membership = {
  memberId: "member-4be2…91c0",
  approved: true,
  role: "admin",
};

export const sampleNetworks: NetworkEntry[] = [
  { name: "owc-main", selected: true, peer: "running" },
  { name: "my-lab", selected: false, peer: "stopped" },
];

export const sampleQueryResult: QueryResult = {
  columns: ["site", "host", "pages", "captures", "last_observed_at"],
  rows: [
    ["gov.uk", "www.gov.uk", 610033, 1244870, "2026-12-06 03:40"],
    ["ycombinator.com", "news.ycombinator.com", 150000, 150088, "2026-12-01 22:31"],
    ["python.org", "docs.python.org", 48210, 96432, "2026-12-04 09:12"],
    ["stripe.com", "stripe.com", 21877, 21877, "2026-11-30 17:05"],
    ["example.com", "shop.example.com", 812, 2552, "2026-11-03 19:40"],
  ],
  elapsedMs: 2100,
};

export const sampleCrawls: CrawlRequest[] = [
  {
    id: "crawl-1",
    pattern: "*.example.org/*",
    site: "example.org",
    limit: null,
    state: "paused",
    captured: 1140,
    pending: 2900,
    reason: "The network is short of storage",
    requestedAt: "2026-12-08 09:12",
  },
  {
    id: "crawl-2",
    pattern: "en.wikipedia.org/wiki/Category:*",
    site: "wikipedia.org",
    limit: 30000,
    state: "waiting",
    captured: 0,
    pending: 0,
    reason: "The network is short of storage",
    requestedAt: "2026-12-08 09:14",
  },
  {
    id: "crawl-3",
    pattern: "tiny-blog.example/*",
    site: "tiny-blog.example",
    limit: null,
    state: "crawling",
    captured: 212,
    pending: 40,
    reason: null,
    requestedAt: "2026-12-09 17:40",
  },
];

export const sampleOwnPeers: OwnPeer[] = [
  {
    peerId: "peer-7f3a…c21e",
    thisMachine: true,
    online: true,
    open: true,
    storageOffered: "200 GB",
    doing: "Crawling 3 sites",
  },
  {
    peerId: "peer-c7d0…4e18",
    thisMachine: false,
    online: true,
    open: false,
    storageOffered: "1.0 TB",
    doing: "Crawling 1 site",
  },
];

export const sampleAccessRequests: AccessRequest[] = [
  { memberId: "member-9a01…e55d", askedAt: "2 hours ago" },
  { memberId: "member-31c7…0b4a", askedAt: "yesterday" },
];

export const sampleRemovals: Removal[] = [
  {
    id: "removal-1",
    target: "https://forum.example.net/thread/9912",
    targetKind: "page",
    removedBy: "member-c3f0…5d21",
    removedAt: "2026-12-08 10:02",
    note: "A private person's home address",
  },
];
