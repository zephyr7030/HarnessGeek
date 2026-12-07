-- The App's frames by FrameTimeline jank type, with their average duration.
select a.jank_type, count(*) n, round(avg(a.dur)/1e6,1) avg_ms
from actual_frame_timeline_slice a join process p using(upid)
where p.name like 'com.harnessgeek%' group by a.jank_type order by n desc;
