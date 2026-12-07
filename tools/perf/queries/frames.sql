-- The App's frames from FrameTimeline: count, janky frames and duration percentiles (ms).
with f as (
  select a.dur, a.jank_type
  from actual_frame_timeline_slice a
  join process p using (upid)
  where p.name like 'com.harnessgeek%'
),
r as (select dur, row_number() over (order by dur) as rn, count(*) over () as n from f)
select
  (select count(*) from f) as frames,
  (select count(*) from f where jank_type != 'None') as janky,
  round(min(case when rn >= n * 0.50 then dur end) / 1e6, 1) as p50_ms,
  round(min(case when rn >= n * 0.90 then dur end) / 1e6, 1) as p90_ms,
  round(min(case when rn >= n * 0.99 then dur end) / 1e6, 1) as p99_ms,
  round(max(dur) / 1e6, 1) as max_ms
from r;
