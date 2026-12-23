# net-snmp agent (BSD licence) as SNMP test server; test tooling only, never shipped.
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends snmpd && rm -rf /var/lib/apt/lists/*
COPY snmpd.conf /etc/snmp/snmpd.conf
ENTRYPOINT ["snmpd", "-f", "-Lo", "-C", "-c", "/etc/snmp/snmpd.conf,/var/lib/snmp/snmpd.conf"]
