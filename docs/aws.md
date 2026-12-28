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
that changes faster than that is not acknowledged. The gateway then waits 30 seconds, connects again
and sends what is waiting as replay, over and over, so data arrives late and in bursts (release 1.3.0
and earlier stop sending for good). `meta` and status are still retained; they are sent rarely.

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

## Sparkplug B

`type: mqtt-sparkplug` with the same address, certificate and `client_id`. It has no `retain` key.
The policy also needs `iot:Publish` and `iot:Receive` on `topic/spBv1.0/<group>/*` and
`iot:Subscribe` on `topicfilter/spBv1.0/<group>/*`.

## AWS IoT SiteWise

An IoT rule writes a point to SiteWise; no asset model is needed. The data arrives as a data stream
whose alias is the UNS topic. One rule per data type (`doubleValue`, `integerValue`, `booleanValue`,
`stringValue`):

```json
{
  "awsIotSqlVersion": "2016-03-23",
  "sql": "SELECT * FROM '<enterprise>/<site>/<line>/<asset>/data/<point>'",
  "actions": [{"iotSiteWise": {
    "roleArn": "arn:aws:iam::<account>:role/<role>",
    "putAssetPropertyValueEntries": [{
      "propertyAlias": "${topic()}",
      "propertyValues": [{
        "value": {"doubleValue": "${v}"},
        "timestamp": {
          "timeInSeconds": "${floor(time_to_epoch(ts, \"yyyy-MM-dd'T'HH:mm:ss.SSSX\") / 1000)}",
          "offsetInNanos": "${(time_to_epoch(ts, \"yyyy-MM-dd'T'HH:mm:ss.SSSX\") % 1000) * 1000000}"
        },
        "quality": "${upper(q)}"
      }]
    }]
  }}]
}
```

The role is assumed by `iot.amazonaws.com` and allows `iotsitewise:BatchPutAssetPropertyValue`.

## What was tested

On 2026-12-28, in `ap-southeast-2`, with the simulator (4 points, one of them every 0.5 s):

- `retain: false` sends; with the default the queue stopped after some 30 messages, also while the
  network was healthy. This was before the 30-second limit on acknowledgements existed; the limit is
  tested against a broker in the tests, not against AWS.
- A backlog of about 900 messages, built while the broker address was unreachable, was sent in less
  than 30 seconds.
- Sparkplug B connects, subscribes to its commands and sends. No command was sent to it.
- The four rules above wrote all four data types to SiteWise.

**Not verified:** recovery after the network is lost while connected. In a 25-minute run the queue kept
every message (none dropped) but had not emptied by the end. The test ran in Docker Desktop, whose
network failed repeatedly on its own during the tests, so the cause is not known. Repeat this on a
real Linux gateway before relying on it. Whether SiteWise received every value was not checked.
