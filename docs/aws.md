# Sending to AWS IoT Core

The `mqtt-json` output connects to AWS IoT Core with an X.509 certificate. **Set `retain: false`.**

```yaml
sinks:
  - id: aws
    type: mqtt-json
    url: mqtts://<prefix>-ats.iot.<region>.amazonaws.com:8883   # `aws iot describe-endpoint --endpoint-type iot:Data-ATS`
    client_id: <thing name>
    retain: false
    client_cert_file: /etc/heptgon/aws/client.pem
    client_key_file: /etc/heptgon/aws/client.key
    queue: { overflow: drop_oldest }
```

## Why `retain: false`

AWS IoT Core takes one retained publish per second per topic
([quotas](https://docs.aws.amazon.com/general/latest/gr/iot-core.html)). With `retain: true` a point
that changes faster than that is not acknowledged, and **the queue of the output stops**: it keeps
filling and sends nothing more. `meta` and status are still retained; they are sent rarely.

## Policy

The certificate needs a policy that allows its own client id and your topics:

```json
{"Version": "2012-10-17", "Statement": [
  {"Effect": "Allow", "Action": "iot:Connect",
   "Resource": "arn:aws:iot:<region>:<account>:client/<thing name>"},
  {"Effect": "Allow", "Action": ["iot:Publish", "iot:RetainPublish"],
   "Resource": "arn:aws:iot:<region>:<account>:topic/<enterprise>/*"}
]}
```

A topic has at most 7 slashes and 256 bytes.

## What was tested

On 2026-12-28, in `ap-southeast-2`, with the simulator (4 points, one of them every 0.5 s), for about
a minute per run. With `retain: false` the queue stayed empty; with the default it stopped after some
30 messages. A broken network, long runs, Sparkplug B and AWS IoT SiteWise were not tested.
