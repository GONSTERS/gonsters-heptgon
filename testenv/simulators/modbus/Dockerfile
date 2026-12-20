# Modbus test server (test tooling only, never shipped). Not linked into Heptgon.
FROM python:3.13-slim
RUN apt-get update && apt-get install -y --no-install-recommends socat && rm -rf /var/lib/apt/lists/*
RUN pip install --no-cache-dir "pymodbus>=3.7,<3.12"
WORKDIR /sim
COPY server.py registers.json ./
ENTRYPOINT ["python", "server.py"]
