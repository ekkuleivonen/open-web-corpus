WITH by_host AS (
  SELECT
    host,
    count(*) AS captures,
    min(observed_at) AS first_observed_at,
    max(observed_at) AS last_observed_at
  FROM captures
  WHERE host IS NOT NULL
  GROUP BY host
),
pages_by_host AS (
  SELECT host, count(*) AS pages
  FROM pages
  GROUP BY host
),
links_by_site AS (
  SELECT pages.host, site_of(links.target_host) AS target_site, count(*) AS links
  FROM pages
  JOIN links ON links.capture_id = pages.capture_id
  WHERE site_of(links.target_host) <> site_of(pages.host)
  GROUP BY pages.host, site_of(links.target_host)
),
links_by_host AS (
  SELECT
    host,
    map(
      array_agg(target_site ORDER BY target_site),
      array_agg(links ORDER BY target_site)
    ) AS links_to
  FROM links_by_site
  GROUP BY host
)
SELECT
  by_host.host,
  site_of(by_host.host) AS site,
  suffix_of(by_host.host) AS suffix,
  coalesce(pages_by_host.pages, 0) AS pages,
  by_host.captures,
  by_host.first_observed_at,
  by_host.last_observed_at,
  coalesce(links_by_host.links_to, map(arrow_cast(make_array(), 'List(Utf8)'), arrow_cast(make_array(), 'List(Int64)'))) AS links_to
FROM by_host
LEFT JOIN pages_by_host ON pages_by_host.host = by_host.host
LEFT JOIN links_by_host ON links_by_host.host = by_host.host
