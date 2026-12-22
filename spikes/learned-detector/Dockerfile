# Spike P's container: other people's Python packages and models run in here.
# Build it with a network. Run it without one whenever the corpus is mounted
# (README.md).
FROM python:3.13-slim-trixie@sha256:608ead88b4be5e5f73e861b3fc7cc07076c9565a907051140a252e4d7be36534
RUN pip install --no-cache-dir --only-binary :all: uv==0.13.15 \
 && useradd --create-home --uid 1000 spike
WORKDIR /env
COPY pyproject.toml uv.lock ./
ENV UV_LINK_MODE=copy UV_PYTHON_DOWNLOADS=never
RUN uv sync --locked --no-cache
ENV PATH=/env/.venv/bin:$PATH PYTHONUNBUFFERED=1 PYTHONDONTWRITEBYTECODE=1 \
    HF_HUB_OFFLINE=1 NO_ALBUMENTATIONS_UPDATE=1
USER spike
WORKDIR /work
