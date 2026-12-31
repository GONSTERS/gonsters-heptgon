# Integration examples

| System | How | Tested |
|---|---|---|
| Node-RED | Import `node-red-flow.json` (Menu, Import). It reads the JSON UNS of the demo (`deploy/demo`); change the broker and the topic for your gateway. | Node-RED 4.1 with the demo |
| Power BI | A `postgresql` output fills a table; load `power-bi.sql` with the PostgreSQL connector. | The query on PostgreSQL 17; not in Power BI |
| Ignition | Add a `mqtt-sparkplug` output and point the MQTT Engine module at the same broker. The tags appear under the group `enterprise-site` (unless `group_id` is set). | **Not tested** with Ignition |
