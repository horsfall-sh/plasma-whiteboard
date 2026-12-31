# A-269: the lab relay as an image. It adds nothing to the build: the binary is the one
# `make linux` writes (static musl, built from the pinned Rust image and Cargo.lock), so
# the image holds exactly what a release holds and nothing else (no shell, no libc).
#
#   make linux
#   docker build -f deploy/lab/Dockerfile -t whiteboard-lab:$(git rev-parse --short=12 HEAD) .
#
# Mount a volume at /data: the boards database lives there (WB_DB=/data/whiteboard.db).
FROM scratch
COPY relay/target-linux/release/wb-relay /wb-relay
COPY LICENSE NOTICE relay/THIRD-PARTY-NOTICES.txt relay/fonts/DEJAVU-LICENSE.txt /licenses/
COPY --chown=10001:10001 deploy/lab/data/ /data/
USER 10001:10001
ENV WB_ADDR=0.0.0.0:8787 \
    WB_DB=/data/whiteboard.db
EXPOSE 8787
VOLUME /data
ENTRYPOINT ["/wb-relay"]
