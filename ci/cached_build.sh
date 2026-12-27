#!/bin/sh
# docker build for the CI jobs, which start with an empty Docker daemon: the
# layers of all stages are kept in the registry, next to the images.
#
#   ci/cached_build.sh <cache name> <docker buildx build arguments>
#
# LAYER_CACHE, set per job:
#   read    take layers from the cache
#   write   and on the default branch, put them back
#   (else)  no cache
#
# Only the default branch writes, whatever the job says. It publishes the image
# people deploy, and a layer from the cache goes into it unseen, so none may come
# from a branch. This is a rule for our own jobs and no access control: a branch
# can change this file, and its job token may push to the registry.
#
# The cache only saves time. Without a registry, or with a cache that is missing
# or can't be written, the build does everything itself.
set -eu

name=${1:?usage: ci/cached_build.sh <cache name> <docker buildx build arguments>}
shift

case "${CI_REGISTRY_IMAGE:+${LAYER_CACHE:-}}" in
    read | write)
        ref=$CI_REGISTRY_IMAGE/cache-measure-74:$name
        set -- --cache-from "type=registry,ref=$ref" "$@"
        # CI_COMMIT_BRANCH, not CI_COMMIT_REF_NAME: a tag can be called "main" too.
        if [ "$LAYER_CACHE" = write ] && [ -n "${CI_COMMIT_BRANCH:-}" ] &&
            [ "$CI_COMMIT_BRANCH" = issue-74-measure ]; then
            # mode=max: the stages before the last one are what takes long.
            set -- --cache-to "type=registry,ref=$ref,mode=max,image-manifest=true,oci-mediatypes=true,compression=zstd,ignore-error=true" "$@"
        fi
        ;;
esac

# Debian's packages are installed anew every week, for the security updates.
#
# --provenance/--sbom off: Docker 29 would otherwise add attestation manifests to
# the index it pushes, and the GitLab registry rejected that with "blob unknown to
# registry".
exec docker buildx build --provenance=false --sbom=false \
    --build-arg PACKAGES_OF="$(date -u +%G-%V)" "$@"
