import type {
  AccessRequest,
  CrawlRequest,
  Member,
  Membership,
  NetworkEntry,
  NetworkRecord,
  OwnPeer,
  QueryResult,
  Removal,
  TableInfo,
} from "../types";
import recordText from "./network-record.toml?raw";
import tables from "./tables.json";

export const sampleTables: TableInfo[] = tables;

export const sampleMembership: Membership = {
  memberId: "member-4be2…91c0",
  approved: true,
  role: "owner",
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
    peerId: "7f3a9b21e4c05d8a6f12b3c47e9d0a51f6b28c3d94e1a7f05c6d2b8e3a91fc21e",
    thisMachine: true,
    online: true,
    open: true,
    storageOffered: "200 GB",
    doing: "Crawling 3 sites",
  },
  {
    peerId: "c7d04a1e9b3f62d85c0e7a4b19f3d6c28e5a0b7d41c96e2f3a8b5d0c7e1f4e18",
    thisMachine: false,
    online: true,
    open: false,
    storageOffered: "1.0 TB",
    doing: "Crawling 1 site",
  },
];

export const sampleAccessRequests: AccessRequest[] = [
  {
    memberId: "member-9a01…e55d",
    askedAt: "2 hours ago",
    note: "Ana from the data journalism course at Tampere. We met at the open data meetup. I want to track how cities word their AI policies.",
  },
  { memberId: "member-31c7…0b4a", askedAt: "yesterday", note: null },
];

export const sampleMembers: Member[] = [
  { memberId: "member-4be2…91c0", role: "owner", approvedAt: "2026-01-12 09:00" },
  { memberId: "member-a11c…90de", role: "admin", approvedAt: "2026-03-02 14:11" },
  { memberId: "member-c3f0…5d21", role: "admin", approvedAt: "2026-04-18 08:40" },
  { memberId: "member-83aa…10f4", role: "member", approvedAt: "2026-06-30 17:25" },
  { memberId: "member-5c1d…e7a2", role: "member", approvedAt: "2026-09-04 11:02" },
  { memberId: "member-0d55…b3f1", role: "member", approvedAt: "2026-05-21 20:14" },
];

export const sampleRecord: NetworkRecord = {
  version: 12,
  text: recordText,
  publishedBy: "member-4be2…91c0",
  publishedAt: "2026-11-28 16:20",
};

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
