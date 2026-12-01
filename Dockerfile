FROM node:22-bookworm-slim AS web
WORKDIR /src/web
COPY web/package*.json ./
RUN npm ci --no-audit --no-fund
COPY web/ ./
RUN npm run build

FROM rust:1-bookworm AS rust
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
COPY deploy/install-collector.sh deploy/collector.service deploy/account-role.json deploy/customer-environment.json deploy/collector-rollout.json ./deploy/
RUN cargo build --release --locked --workspace

FROM debian:bookworm-slim AS collector
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=rust /src/target/release/infra-collector /usr/local/bin/infra-collector
USER 65532:65532
ENV INFRA_BIND=0.0.0.0:9108
EXPOSE 9108
ENTRYPOINT ["infra-collector"]

FROM public.ecr.aws/aws-cli/aws-cli:latest AS awscli

FROM python:3.14-slim-bookworm AS server
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
COPY forecast/requirements.txt /opt/forecast-requirements.txt
RUN python3 -m venv /opt/forecast && /opt/forecast/bin/pip install --no-cache-dir -r /opt/forecast-requirements.txt
COPY --from=awscli /usr/local/aws-cli /usr/local/aws-cli
RUN ln -s /usr/local/aws-cli/v2/current/bin/aws /usr/local/bin/aws && mkdir -p /app/data && chown 10001:10001 /app/data
COPY --from=rust /src/target/release/infra-server /usr/local/bin/infra-server
COPY --from=web /src/web/dist /app/web
COPY config/default.json /app/config.json
COPY forecast/worker.py /app/forecast/worker.py
WORKDIR /app
USER 10001:10001
ENV INFRA_BIND=0.0.0.0:8080 INFRA_CONFIG=/app/config.json INFRA_DATA_DIR=/app/data INFRA_WEB_DIR=/app/web INFRA_FORECAST_PYTHON=/opt/forecast/bin/python INFRA_FORECAST_WORKER=/app/forecast/worker.py
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s CMD curl --fail --silent http://127.0.0.1:8080/healthz || exit 1
ENTRYPOINT ["infra-server"]
