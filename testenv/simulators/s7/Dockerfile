# S7 test server on top of Snap7 (test tooling only; a separate process, never linked into Heptgon).
FROM python:3.13-slim
RUN pip install --no-cache-dir "python-snap7>=2,<3"
WORKDIR /sim
COPY server.py .
ENTRYPOINT ["python", "server.py"]
