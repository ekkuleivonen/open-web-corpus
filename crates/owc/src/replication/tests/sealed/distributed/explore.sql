SELECT site FROM (
  SELECT site, host, path, url, redirect_url,
         row_number() OVER (PARTITION BY url ORDER BY observed_at DESC, capture_id) AS newest
  FROM captures WHERE NOT flagged AND site = site_of('www.example.com')
)
WHERE newest = 1 AND redirect_url IS NULL LIMIT 1;

SELECT DISTINCT site FROM (
  SELECT site, host, path, url, redirect_url,
         row_number() OVER (PARTITION BY url ORDER BY observed_at DESC, capture_id) AS newest
  FROM captures WHERE NOT flagged AND site LIKE '%exam%' ESCAPE '\'
)
WHERE newest = 1 AND redirect_url IS NULL ORDER BY site LIMIT 10;

SELECT destination, sources FROM (
  SELECT site_of(l.target_host) AS destination, count(DISTINCT c.url) AS sources
  FROM captures c JOIN links l USING (capture_id)
  WHERE c.site = 'example.com'
  GROUP BY site_of(l.target_host)
)
WHERE destination IN (SELECT site FROM (
  SELECT site, host, path, url, redirect_url,
         row_number() OVER (PARTITION BY url ORDER BY observed_at DESC, capture_id) AS newest
  FROM captures WHERE NOT flagged AND site <> 'example.com'
)
WHERE newest = 1 AND redirect_url IS NULL)
ORDER BY sources DESC, destination LIMIT 15;

SELECT DISTINCT host FROM (
  SELECT site, host, path, url, redirect_url,
         row_number() OVER (PARTITION BY url ORDER BY observed_at DESC, capture_id) AS newest
  FROM captures WHERE NOT flagged AND site = 'example.com'
)
WHERE newest = 1 AND redirect_url IS NULL ORDER BY host LIMIT 51 OFFSET 0;

SELECT DISTINCT
  CASE WHEN strpos(rest, '/') > 0 THEN split_part(rest, '/', 1) || '/' END AS branch,
  CASE WHEN strpos(rest, '/') = 0 THEN url END AS page_url
FROM (SELECT url, substr(path, 2) AS rest FROM (
  SELECT site, host, path, url, redirect_url,
         row_number() OVER (PARTITION BY url ORDER BY observed_at DESC, capture_id) AS newest
  FROM captures WHERE NOT flagged AND site = 'example.com' AND host = 'example.com' AND path LIKE '/%' ESCAPE '\'
)
WHERE newest = 1 AND redirect_url IS NULL)
ORDER BY branch, page_url LIMIT 51 OFFSET 0;

SELECT capture_id, observed_at, http_status, flags, redirect_url, media_type, format, crawl, peer, has_body,
       content_sha256, lead(content_sha256) OVER (ORDER BY observed_at DESC, capture_id) AS previous_hash
FROM captures WHERE site = 'example.com' AND url = 'https://example.com/product'
ORDER BY observed_at DESC, capture_id LIMIT 51 OFFSET 0;

SELECT e.parse_error FROM captures c JOIN documents e USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'product' LIMIT 1;

SELECT e.node_index, e.kind, e.name, e.subtree_end_index,
       CASE WHEN octet_length(array_to_string(map_keys(e.attributes), ','))
               + octet_length(array_to_string(map_values(e.attributes), ',')) <= 2048 THEN e.attributes END,
       substr(e.value, 1, 2049)
FROM captures c JOIN dom e USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'product' AND e.parent_index = 2 AND e.sibling_index BETWEEN 0 AND 50
ORDER BY e.node_index LIMIT 51;

SELECT value_index, kind, path, array_indices, node_index, substr(raw, 1, 2049)
FROM (SELECT e.* FROM captures c JOIN json e USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'product' AND e.parent_index = 0 ORDER BY e.value_index LIMIT 51 OFFSET 0)
ORDER BY value_index;

SELECT e.row_index, cardinality(e.cells), substr(e.cells[1], 1, 2049), substr(e.cells[2], 1, 2049), substr(e.cells[3], 1, 2049), substr(e.cells[4], 1, 2049), substr(e.cells[5], 1, 2049), substr(e.cells[6], 1, 2049), substr(e.cells[7], 1, 2049), substr(e.cells[8], 1, 2049), substr(e.cells[9], 1, 2049), substr(e.cells[10], 1, 2049), substr(e.cells[11], 1, 2049), substr(e.cells[12], 1, 2049)
FROM captures c JOIN csv e USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'table.csv' AND e.row_index BETWEEN 0 AND 50
ORDER BY e.row_index LIMIT 51;

SELECT c.url, c.observed_at, c.capture_id,
       e.name, e.text
FROM captures c JOIN dom e USING (capture_id)
WHERE c.site = 'example.com'
  AND e.kind = 'element' AND e.name = 'a'
ORDER BY c.observed_at DESC, c.capture_id, e.node_index
LIMIT 100;

SELECT c.url, c.observed_at, c.capture_id,
       e.path, e.array_indices, e.raw
FROM captures c JOIN json e USING (capture_id)
WHERE c.site = 'example.com'
  AND e.path = '["price"]'
ORDER BY c.observed_at DESC, c.capture_id, e.value_index
LIMIT 100;

SELECT c.url, c.observed_at, c.capture_id,
       e.row_index, e.cells[2] AS cell
FROM captures c JOIN csv e USING (capture_id)
WHERE c.site = 'example.com'
  AND e.cells[2] IS NOT NULL
ORDER BY c.observed_at DESC, c.capture_id, e.row_index
LIMIT 100;
