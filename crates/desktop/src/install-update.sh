pid=$1
app=$2
stage=$3
while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done
if /bin/mv "$app" "$stage/previous.app"; then
    if /bin/mv "$stage/PxPaste.app" "$app" && /usr/bin/open "$app" --args --dashboard; then
        /bin/rm -rf "$stage/previous.app"
        /bin/rmdir "$stage"
        exit 0
    fi
    if [ -e "$app" ]; then /bin/mv "$app" "$stage/failed.app"; fi
    /bin/mv "$stage/previous.app" "$app"
fi
/usr/bin/open "$app"
/usr/bin/osascript -e 'display alert "PxPaste update failed" message "Please check the application folder permissions."'

