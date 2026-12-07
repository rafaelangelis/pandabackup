"""Cria um bucket com versionamento e Object Lock (retenção padrão) num S3
de TESTE (Fase 11b). Faz o papel do dono do bucket, que configura a trava
no console do serviço: o app nunca mexe na configuração do bucket.

Só biblioteca padrão (assinatura SigV4 própria). Uso:

    python bucket-trava.py <http://127.0.0.1:porta> <região> <chave-admin>
        <arquivo-do-segredo-admin> <bucket> <COMPLIANCE|GOVERNANCE> <dias>
"""
import base64
import datetime
import hashlib
import hmac
import http.client
import sys
import urllib.parse


def request(endpoint, region, access, secret, method, path, query=None, body=b"", headers=None):
    u = urllib.parse.urlsplit(endpoint)
    if u.scheme != "http" or u.hostname not in ("127.0.0.1", "localhost"):
        raise SystemExit("só para servidor de teste local (http://127.0.0.1)")
    host = u.netloc
    query = query or {}
    headers = dict(headers or {})
    now = datetime.datetime.now(datetime.timezone.utc)
    amz = now.strftime("%Y%m%dT%H%M%SZ")
    day = now.strftime("%Y%m%d")
    payload = hashlib.sha256(body).hexdigest()
    headers.update({"host": host, "x-amz-date": amz, "x-amz-content-sha256": payload})
    q = "&".join(
        f"{urllib.parse.quote(k, safe='-_.~')}={urllib.parse.quote(v, safe='-_.~')}"
        for k, v in sorted(query.items())
    )
    low = {k.lower(): str(v).strip() for k, v in headers.items()}
    signed = ";".join(sorted(low))
    canonical = "\n".join(
        [method, urllib.parse.quote(path, safe="/-_.~"), q,
         "".join(f"{k}:{low[k]}\n" for k in sorted(low)), signed, payload]
    )
    scope = f"{day}/{region}/s3/aws4_request"
    to_sign = "\n".join(
        ["AWS4-HMAC-SHA256", amz, scope, hashlib.sha256(canonical.encode()).hexdigest()]
    )
    key = ("AWS4" + secret).encode()
    for part in (day, region, "s3", "aws4_request"):
        key = hmac.new(key, part.encode(), hashlib.sha256).digest()
    sig = hmac.new(key, to_sign.encode(), hashlib.sha256).hexdigest()
    headers["Authorization"] = (
        f"AWS4-HMAC-SHA256 Credential={access}/{scope}, SignedHeaders={signed}, Signature={sig}"
    )
    c = http.client.HTTPConnection(host, timeout=60)
    c.request(method, urllib.parse.quote(path, safe="/-_.~") + ("?" + q if q else ""),
              body=body, headers=headers)
    r = c.getresponse()
    return r.status, r.read()


def main():
    if len(sys.argv) != 8:
        raise SystemExit(__doc__)
    endpoint, region, access, secret_file, bucket, mode, days = sys.argv[1:]
    secret = open(secret_file, encoding="utf-8").read().strip()
    if mode not in ("COMPLIANCE", "GOVERNANCE") or not days.isdigit():
        raise SystemExit("modo COMPLIANCE|GOVERNANCE e dias inteiros")
    path = "/" + bucket
    st, body = request(endpoint, region, access, secret, "PUT", path,
                       headers={"x-amz-bucket-object-lock-enabled": "true"})
    if st not in (200, 409):
        raise SystemExit(f"criar bucket: {st} {body[:300]!r}")
    cfg = (
        '<ObjectLockConfiguration xmlns="http://s3.amazonaws.com/doc/2006-03-01/">'
        "<ObjectLockEnabled>Enabled</ObjectLockEnabled><Rule><DefaultRetention>"
        f"<Mode>{mode}</Mode><Days>{int(days)}</Days></DefaultRetention></Rule>"
        "</ObjectLockConfiguration>"
    ).encode()
    md5 = base64.b64encode(hashlib.md5(cfg).digest()).decode()
    st, body = request(endpoint, region, access, secret, "PUT", path, {"object-lock": ""},
                       cfg, {"content-md5": md5})
    if st != 200:
        raise SystemExit(f"configurar trava: {st} {body[:300]!r}")
    st, body = request(endpoint, region, access, secret, "GET", path, {"versioning": ""})
    if st != 200 or b"<Status>Enabled</Status>" not in body:
        raise SystemExit(f"versionamento não ficou ligado: {st} {body[:300]!r}")
    print(f"bucket {bucket}: versionamento + Object Lock {mode} {days} dia(s)")


if __name__ == "__main__":
    main()
