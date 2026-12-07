-- CPU time of HarnessGeek processes and the WebView renderer over the whole trace.
select p.name, round(sum(s.dur)/1e6) cpu_ms
from sched s join thread t using(utid) join process p using(upid)
where p.name like '%harnessgeek%' or p.name like '%sandboxed%' group by p.upid order by cpu_ms desc limit 4;
