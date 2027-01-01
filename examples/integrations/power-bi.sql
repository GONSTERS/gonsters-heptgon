-- One row per point and minute, for Power BI (DirectQuery or import) on the table of a
-- postgresql output (user manual, "PostgreSQL"). Only good values are counted.
select date_trunc('minute', time) as minute,
       asset,
       point,
       avg(value) as average,
       min(value) as minimum,
       max(value) as maximum,
       count(*)   as samples
from heptgon_samples
where quality = 'good' and value is not null and time > now() - interval '7 days'
group by 1, 2, 3
order by 1, 2, 3;
