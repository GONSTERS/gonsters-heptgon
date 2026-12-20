# Independent Sparkplug B decoder and host simulator (test tooling only, never shipped).
FROM python:3.13-slim
RUN pip install --no-cache-dir "protobuf>=5,<8" "grpcio-tools>=1.70" "paho-mqtt>=2,<3"
WORKDIR /sp
COPY sparkplug_b.proto .
RUN python -m grpc_tools.protoc -I. --python_out=. sparkplug_b.proto
COPY sp_tool.py validator.py test_validator.py ./
ENTRYPOINT ["python", "sp_tool.py"]
