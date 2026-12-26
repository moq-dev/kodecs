#!/usr/bin/env bash
# Uploads clips to the public B2 bucket kodecs-moq-dev, each under <sha256>/<file name> so an
# upload never changes older pins. Prints entries for inputs/h264-clips.txt or inputs/h264-sources.txt:
# clip-<name> for encode.sh's <name>.264 files, and source-<name> for a sources.sh directory
# packed whole with `tar -czf <name>.tar.gz <name>`, keeping the top directory `just fetch` strips.
#
#   upload.sh FILE...
#
# Needs bws, jq, curl, sha1sum, and sha256sum. Kixel's Bitwarden Secrets Manager holds a B2 key
# that can make keys but not write files, so this makes a key that can write only to the
# bucket, for an hour, and deletes it on exit.
set -euo pipefail

bucket=kodecs-moq-dev
[[ $# -gt 0 ]] || {
	echo "usage: upload.sh FILE..." >&2
	exit 1
}

# Credentials and tokens reach curl on stdin, never in its arguments, which other users can list.
authorize() {
	curl -fsS -K - https://api.backblazeb2.com/b2api/v3/b2_authorize_account <<< "user = \"$1:$2\""
}
b2() {
	local call=$1 token=$2 body=$3
	curl -fsS -H @- -d "$body" "$api/b2api/v3/$call" <<< "Authorization: $token"
}

secrets=$(bws secret list)
secret() { jq -r --arg key "$1" '.[] | select(.key == $key) | .value' <<< "$secrets"; }
auth=$(authorize "$(secret b2-us-east-key-id)" "$(secret b2-us-east-key)")
unset secrets
api=$(jq -r .apiInfo.storageApi.apiUrl <<< "$auth")
download=$(jq -r .apiInfo.storageApi.downloadUrl <<< "$auth")
account=$(jq -r .accountId <<< "$auth")
token=$(jq -r .authorizationToken <<< "$auth")
unset auth

bucket_id=$(b2 b2_list_buckets "$token" "$(jq -nc --arg a "$account" --arg b "$bucket" '{accountId: $a, bucketName: $b}')" |
	jq -r '.buckets[0].bucketId // empty')
[[ -n $bucket_id ]] || {
	echo "B2 bucket $bucket does not exist" >&2
	exit 1
}

key=$(b2 b2_create_key "$token" "$(jq -nc --arg a "$account" --arg b "$bucket_id" \
	'{accountId: $a, bucketId: $b, capabilities: ["writeFiles"], keyName: "kodecs-clips-upload", validDurationInSeconds: 3600}')")
key_id=$(jq -r .applicationKeyId <<< "$key")
trap 'b2 b2_delete_key "$token" "$(jq -nc --arg k "$key_id" "{applicationKeyId: \$k}")" > /dev/null' EXIT
upload_token=$(authorize "$key_id" "$(jq -r .applicationKey <<< "$key")" | jq -r .authorizationToken)
unset key

for file in "$@"; do
	name=$(basename "$file")
	sha256=$(sha256sum "$file" | cut -d' ' -f1)
	path=$sha256/$name
	sha1=$(sha1sum "$file" | cut -d' ' -f1)
	# B2 answers 503 when the upload URL's server is full, and its upload protocol is then to
	# ask for another URL.
	for attempt in 1 2 3 4 5; do
		target=$(b2 b2_get_upload_url "$upload_token" "$(jq -nc --arg b "$bucket_id" '{bucketId: $b}')")
		status=$(curl -sS -o /dev/null -w '%{http_code}' -H @- \
			-H "X-Bz-File-Name: $path" \
			-H "Content-Type: b2/x-auto" \
			-H "X-Bz-Content-Sha1: $sha1" \
			--data-binary "@$file" "$(jq -r .uploadUrl <<< "$target")" \
			<<< "Authorization: $(jq -r .authorizationToken <<< "$target")")
		[[ $status == 503 ]] || break
	done
	if [[ $status != 200 ]]; then
		echo "uploading $file: B2 answered $status after $attempt attempts" >&2
		exit 1
	fi
	kind=$([[ $name == *.tar.gz ]] && echo source || echo clip)
	printf '%s\t%s\t%s\n' "$kind-${name%%.*}" "$sha256" "$download/file/$bucket/$path"
done
