# syntax=docker/dockerfile:1

# ---------- Build stage ----------
FROM node:26-alpine@sha256:6bd9ab43c0ec0190ca7b2d193906cb8b7edf6e7f4afa43ddeccd6452710bffb5 AS builder
WORKDIR /build

# Install dependencies from the committed lockfile for reproducible builds.
COPY package.json package-lock.json ./
RUN npm ci --ignore-scripts

# Build the production bundle into /build/dist.
COPY . .
RUN npm run build

# ---------- Runtime stage ----------
FROM nginx:1.31-alpine@sha256:7fc0fb4af7bf006aeb31aea88069976060f8f0a0a86b667126742cc17f4e31ae
# Run as the image's unprivileged `nginx` user. The official entrypoint renders
# the template into /etc/nginx/conf.d and the worker writes its temp files to
# /var/cache/nginx, so both must be owned by `nginx`. The worker binds the
# unprivileged port 8080 (see nginx.conf.template).
RUN chown -R nginx:nginx /etc/nginx/conf.d /var/cache/nginx \
    && touch /run/nginx.pid \
    && chown nginx:nginx /run/nginx.pid
# Serve the built SPA and reverse-proxy /api to the backend service. nginx.conf
# is a template: the official nginx entrypoint substitutes `${...}` env vars
# from /etc/nginx/templates into conf.d.
COPY nginx.conf.template /etc/nginx/templates/default.conf.template
COPY --from=builder /build/dist /usr/share/nginx/html

USER nginx
EXPOSE 8080
