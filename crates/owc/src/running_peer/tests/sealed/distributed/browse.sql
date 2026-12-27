SELECT capture_id, observed_at, http_status, flagged, flags, redirect_url, media_type, format,
       response_time, byte_length, has_body, content_sha256, requested_url, peer, fleet_id,
       lead(content_sha256) OVER (ORDER BY observed_at DESC, capture_id) AS previous_hash
FROM captures
WHERE site = 'example.com' AND url = 'https://example.com/product'
ORDER BY observed_at DESC, capture_id
LIMIT 51 OFFSET 0;

SELECT d.text, d.parse_error
FROM captures c
JOIN documents d USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'product'
LIMIT 1;

SELECT site_of(l.target_host) AS target_site, l.target_url, l.anchor_text
FROM captures c
JOIN links l USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'links'
ORDER BY target_site, l.target_url, l.node_index
LIMIT 501;

SELECT p.site, p.url, l.anchor_text
FROM pages p
JOIN links l USING (capture_id)
WHERE l.target_url = 'https://example.com/'
ORDER BY p.site, p.url, l.node_index
LIMIT 501;

SELECT DISTINCT site
FROM hosts
WHERE pages > 0;

SELECT count(*) AS total
FROM captures c
JOIN dom e USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'product';

SELECT count(*) AS total
FROM captures c
JOIN json e USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'product';

SELECT count(*) AS total
FROM captures c
JOIN csv e USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'table.csv';

SELECT e.node_index, e.depth, e.kind, e.name, e.attributes, substr(e.text, 1, 500) AS text
FROM captures c
JOIN dom e USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'product'
ORDER BY e.node_index
LIMIT 101 OFFSET 0;

SELECT e.value_index, e.parent_index, e.path, e.array_indices, e.kind, substr(e.raw, 1, 500) AS raw
FROM captures c
JOIN json e USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'product'
ORDER BY e.value_index
LIMIT 101 OFFSET 0;

SELECT e.row_index, e.cells, substr(e.raw, 1, 500) AS raw
FROM captures c
JOIN csv e USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'table.csv'
ORDER BY e.row_index
LIMIT 101 OFFSET 0;

SELECT e.node_index, e.depth, e.kind, e.name, e.attributes, e.text
FROM captures c
JOIN dom e USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'product'
ORDER BY e.node_index
LIMIT 100;

SELECT e.value_index, e.parent_index, e.path, e.array_indices, e.kind, e.raw
FROM captures c
JOIN json e USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'product'
ORDER BY e.value_index
LIMIT 100;

SELECT e.row_index, e.cells, e.raw
FROM captures c
JOIN csv e USING (capture_id)
WHERE c.site = 'example.com' AND c.capture_id = 'table.csv'
ORDER BY e.row_index
LIMIT 100;
