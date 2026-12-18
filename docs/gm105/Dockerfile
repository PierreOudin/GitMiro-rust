# GM-105: throwaway image with Debian 12's Git 2.39.5 (/usr/bin/git) and Git 2.48.2, 2.49.0, 2.49.1 and 2.50.2 built
# from signed kernel.org sources (/opt/git-<version>). Build from the repository root (Docker Desktop running):
#   docker build -t gm105-git -f docs/gm105/Dockerfile docs/gm105
# Remove after use: docker rmi gm105-git
FROM rust:1.94-bookworm
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends gnupg libcurl4-openssl-dev libexpat1-dev \
    libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev pkg-config >/dev/null \
    && rm -rf /var/lib/apt/lists/*
COPY build-git.sh /opt/build-git.sh
RUN bash /opt/build-git.sh 2.48.2 2.49.0 2.49.1 2.50.2
RUN useradd -m tester
