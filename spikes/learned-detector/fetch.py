# Downloads Spike P's models and sample into /data, each checked against a
# checksum written here or in sample.json. Runs in the container, with a
# network and without the corpus.
import concurrent.futures as cf, hashlib, json, os, urllib.parse, urllib.request

HF = "https://huggingface.co/"
MODELS = [
    ("racineai/UI-DETR-1", "0f0dda5ec55a9a873f2937dd755863df6218ef80", "model.pth", "ui-detr-1.pth",
     "7199c4bc8fa51ad08d401f4572fadf58be6cc5a482b042ca2a9c774b709c285c"),
    ("minpeter/aether", "cc189c6f064648e8b82c69c6ad9c695169ead0de", "aether-v4-s.onnx", "aether-v4-s.onnx",
     "3acc2b2c3b0c1a4a7c283d80871ff7ba057b9089c6e3662e60542103d11e04e5"),
]


def sha256(p):
    with open(p, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def git_sha1(p):
    b = open(p, "rb").read()
    return hashlib.sha1(b"blob %d\0" % len(b) + b).hexdigest()


def get(url, to, digest, want):
    if os.path.exists(to) and digest(to) == want:
        return 0
    os.makedirs(os.path.dirname(to), exist_ok=True)
    part = to + ".part"
    for attempt in range(4):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "python"}), timeout=60) as r, open(part, "wb") as f:
                while b := r.read(1 << 20):
                    f.write(b)
            break
        except OSError as e:
            if attempt == 3:
                raise SystemExit(f"{url}: {e}")
    if (got := digest(part)) != want:
        os.remove(part)
        raise SystemExit(f"{url}: checksum {got}, wanted {want}")
    os.replace(part, to)
    return os.path.getsize(to)


jobs = [(f"{HF}{repo}/resolve/{rev}/{name}", f"/data/models/{to}", sha256, want) for repo, rev, name, to, want in MODELS]
s = json.load(open("/work/sample.json", encoding="utf-8"))
for f in s["files"]:
    for k, dig, want in (("png", sha256, f["png_sha256"]), ("json", git_sha1, f["json_git_sha1"])):
        jobs.append((f"{HF}datasets/{s['dataset']}/resolve/{s['revision']}/{urllib.parse.quote(f[k])}", "/data/groundcua/" + f[k], dig, want))
with cf.ThreadPoolExecutor(8) as ex:
    n = sum(ex.map(lambda j: get(*j), jobs))
print(len(jobs), "files, all checksums right;", round(n / 1e6, 1), "MB fetched now")
