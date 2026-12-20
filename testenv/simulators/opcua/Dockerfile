# OPC UA test server (test tooling only; a separate process, never linked into Heptgon).
# asyncua is LGPL-3.0: acceptable only because it is never distributed or linked with Heptgon.
FROM python:3.13-slim
RUN pip install --no-cache-dir "asyncua>=1.1,<2" "cryptography>=42"
WORKDIR /sim
COPY server.py .
ENTRYPOINT ["python", "server.py"]
