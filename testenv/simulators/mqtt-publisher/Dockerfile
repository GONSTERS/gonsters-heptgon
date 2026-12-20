FROM python:3.13-slim
RUN pip install --no-cache-dir "paho-mqtt>=2,<3"
WORKDIR /pub
COPY publisher.py .
ENTRYPOINT ["python", "publisher.py"]
