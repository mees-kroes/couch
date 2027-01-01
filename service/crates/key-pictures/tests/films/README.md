# Sample films for `key-pictures` tests

Generated with FFmpeg 7.1.6 (`testsrc2`, 192x108, 25 fps, 8 s, key picture every 2 s at 0 s, 2 s, 4 s, 6 s).

```sh
cat > /tmp/sample_sub.srt << 'EOF'
1
00:00:00,500 --> 00:00:02,500
First line

2
00:00:04,500 --> 00:00:06,500
Second line
EOF

# H.264 in MKV (video + AAC audio + SRT subtitle)
ffmpeg -y -v error \
  -f lavfi -i testsrc2=size=192x108:rate=25:duration=8 \
  -f lavfi -i sine=frequency=440:sample_rate=16000:duration=8 \
  -i /tmp/sample_sub.srt \
  -map 0:v -map 1:a -map 2:s \
  -c:v libx264 -pix_fmt yuv420p -crf 36 -preset slow \
  -x264-params keyint=50:min-keyint=50:scenecut=0 \
  -c:a aac -b:a 16k -c:s srt \
  h264.mkv

# H.264 in MP4 (moov in front, video + AAC audio)
ffmpeg -y -v error \
  -f lavfi -i testsrc2=size=192x108:rate=25:duration=8 \
  -f lavfi -i sine=frequency=440:sample_rate=16000:duration=8 \
  -c:v libx264 -pix_fmt yuv420p -crf 36 -preset slow \
  -x264-params keyint=50:min-keyint=50:scenecut=0 \
  -c:a aac -b:a 16k -movflags +faststart \
  h264-faststart.mp4

# H.264 in MP4 (moov at the end, video + AAC audio)
ffmpeg -y -v error \
  -f lavfi -i testsrc2=size=192x108:rate=25:duration=8 \
  -f lavfi -i sine=frequency=440:sample_rate=16000:duration=8 \
  -c:v libx264 -pix_fmt yuv420p -crf 36 -preset slow \
  -x264-params keyint=50:min-keyint=50:scenecut=0 \
  -c:a aac -b:a 16k \
  h264-tailmoov.mp4

# HEVC 10-bit in MKV (video + AAC audio)
ffmpeg -y -v error \
  -f lavfi -i testsrc2=size=192x108:rate=25:duration=8 \
  -f lavfi -i sine=frequency=440:sample_rate=16000:duration=8 \
  -c:v libx265 -pix_fmt yuv420p10le -crf 36 -preset medium \
  -x265-params keyint=50:min-keyint=50:scenecut=0:open-gop=0:log-level=error \
  -c:a aac -b:a 16k \
  hevc10.mkv

# HEVC 10-bit in MP4
ffmpeg -y -v error \
  -f lavfi -i testsrc2=size=192x108:rate=25:duration=8 \
  -c:v libx265 -pix_fmt yuv420p10le -crf 36 -preset medium -tag:v hvc1 \
  -x265-params keyint=50:min-keyint=50:scenecut=0:open-gop=0:log-level=error \
  -movflags +faststart \
  hevc10.mp4

# AV1 in MKV
ffmpeg -y -v error \
  -f lavfi -i testsrc2=size=192x108:rate=25:duration=8 \
  -c:v libaom-av1 -pix_fmt yuv420p -crf 44 -b:v 0 -cpu-used 6 -g 50 -keyint_min 50 \
  av1.mkv

# AV1 in MP4
ffmpeg -y -v error \
  -f lavfi -i testsrc2=size=192x108:rate=25:duration=8 \
  -c:v libaom-av1 -pix_fmt yuv420p -crf 44 -b:v 0 -cpu-used 6 -g 50 -keyint_min 50 \
  -movflags +faststart \
  av1.mp4

# VP9 in WebM (video + Opus audio)
ffmpeg -y -v error \
  -f lavfi -i testsrc2=size=192x108:rate=25:duration=8 \
  -f lavfi -i sine=frequency=440:sample_rate=48000:duration=8 \
  -c:v libvpx-vp9 -pix_fmt yuv420p -crf 44 -b:v 0 -speed 4 -g 50 -keyint_min 50 \
  -c:a libopus -b:a 12k \
  vp9.webm

# VP9 in MP4
ffmpeg -y -v error \
  -f lavfi -i testsrc2=size=192x108:rate=25:duration=8 \
  -c:v libvpx-vp9 -pix_fmt yuv420p -crf 44 -b:v 0 -speed 4 -g 50 -keyint_min 50 \
  -movflags +faststart \
  vp9.mp4
```
