# Picks Spike P's GroundCUA sample from the dataset's file list, as Hugging
# Face's API gives it: 10 screenshots from each of 20 apps, at random with a
# fixed seed. Writes sample.json, which is committed: names and checksums only.
#
#   python -I pick.py <api/datasets/ServiceNow/GroundCUA?blobs=true as a file>
import collections, json, random, sys

APPS, EACH, SEED = 20, 10, 20261222

d = json.load(open(sys.argv[1], encoding="utf-8"))
files = {s["rfilename"]: s for s in d["siblings"]}
pairs = collections.defaultdict(list)
for name, s in files.items():
    top, _, rest = name.partition("/")
    if top == "images" and name.endswith(".png"):
        j = "data/" + rest[:-4] + ".json"
        if j in files:
            pairs[rest.split("/")[0]].append((name, j))
rng = random.Random(SEED)
apps = sorted(rng.sample(sorted(a for a, p in pairs.items() if len(p) >= 100), APPS))
out = []
for a in apps:
    for png, js in sorted(rng.sample(sorted(pairs[a]), EACH)):
        out.append({"app": a, "png": png, "png_sha256": files[png]["lfs"]["sha256"],
                    "json": js, "json_git_sha1": files[js]["blobId"],
                    "size": files[png]["size"] + files[js]["size"]})
json.dump({"dataset": d["id"], "revision": d["sha"], "seed": SEED, "files": out},
          open("sample.json", "w", encoding="utf-8", newline="\n"), indent=0)
print(len(out), "screenshots,", round(sum(o["size"] for o in out) / 1e6, 1), "MB,", apps)
