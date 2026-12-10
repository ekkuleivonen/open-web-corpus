WITH attempts AS (
  SELECT
    url,
    observed_at AS last_attempt_at,
    http_status AS last_attempt_http_status,
    row_number() OVER (PARTITION BY url ORDER BY observed_at DESC, capture_id) AS newest
  FROM captures
),
complete AS (
  SELECT
    url,
    host,
    site,
    capture_id,
    observed_at,
    redirect_url,
    row_number() OVER (PARTITION BY url ORDER BY observed_at DESC, capture_id) AS newest
  FROM captures
  WHERE is_complete
)
SELECT
  complete.url,
  complete.host,
  complete.site,
  complete.capture_id,
  complete.observed_at,
  attempts.last_attempt_at,
  attempts.last_attempt_http_status
FROM complete
JOIN attempts ON attempts.url = complete.url AND attempts.newest = 1
WHERE complete.newest = 1 AND complete.redirect_url IS NULL
