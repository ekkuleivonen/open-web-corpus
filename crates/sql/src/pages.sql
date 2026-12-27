WITH attempts AS (
  SELECT
    url,
    observed_at AS last_attempt_at,
    http_status AS last_attempt_http_status,
    row_number() OVER (PARTITION BY url ORDER BY observed_at DESC, capture_id) AS newest
  FROM captures
),
unflagged AS (
  SELECT
    url,
    host,
    site,
    capture_id,
    observed_at,
    fetch_method,
    fetch_browser,
    redirect_url,
    row_number() OVER (PARTITION BY url ORDER BY observed_at DESC, capture_id) AS newest
  FROM captures
  WHERE NOT flagged
)
SELECT
  unflagged.url,
  unflagged.host,
  unflagged.site,
  unflagged.capture_id,
  unflagged.observed_at,
  unflagged.fetch_method,
  unflagged.fetch_browser,
  attempts.last_attempt_at,
  attempts.last_attempt_http_status
FROM unflagged
JOIN attempts ON attempts.url = unflagged.url AND attempts.newest = 1
WHERE unflagged.newest = 1 AND unflagged.redirect_url IS NULL
