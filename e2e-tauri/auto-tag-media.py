"""Synthetic audio fixtures and independent readback, never an application backend."""
import hashlib, json, pathlib, struct, subprocess, sys

MB = '11111111-1111-4111-8111-111111111111'
CONFLICT = '22222222-2222-4222-8222-222222222222'

def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def read(path):
    raw_tags = json.loads(subprocess.check_output(["ffprobe","-v","error","-show_entries","format_tags","-of","json",str(path)]))["format"].get("tags",{})
    aliases = {"album_artist":"albumartist", "track":"tracknumber", "disc":"discnumber", "year":"date", "description":"comment"}
    tags = {aliases.get(key.lower(),key.lower()):[value] for key,value in raw_tags.items()}
    keys = ['title','artist','album','albumartist','date','genre','tracknumber','discnumber','comment']
    values = {key: list(tags.get(key, [])) for key in keys}
    audio = subprocess.check_output(['ffmpeg','-v','error','-i',str(path),'-map','0:a:0','-c','copy','-f','hash','-hash','sha256','-'], text=True).strip()
    frames = []
    if path.suffix == '.mp3':
        raw = path.read_bytes()
        assert raw[:3] == b'ID3' and raw[3] in [3,4]
        size = lambda b: sum(v << (7 * (3-i)) for i,v in enumerate(b))
        end, offset = size(raw[6:10])+10, 10
        while offset+10 <= end and raw[offset]:
            header = raw[offset:offset+10]
            length = size(header[4:8]) if raw[3] == 4 else int.from_bytes(header[4:8], 'big')
            frame = raw[offset:offset+10+length]
            assert length > 0 and offset+10+length <= end
            if header[:4] == b'TXXX': frames.append(frame.hex())
            offset += 10+length
    return {'tags': values, 'audio': audio, 'txxx': frames, 'sha256': digest(path)}

def prepare(root):
    groups = [
      ('Catalogue', [('First', {'date':'1999','genre':'Jazz','track':'7'}), ('Second', {}), ('Third', {})]),
      ('Sessions (Night Remix)', [('Target (Night Remix)', {'genre':'Electronic'})]),
      ('Arrangements', [('Style (Instrumental)', {'genre':'Pop'}), ('Role (Karaoke)', {'genre':'Karaoke'})]),
      ('Ordered Extras', [('One', {'genre':'Electronic'}), ('Two', {'genre':'Electronic'})]),
      ('Conflicting Credits', [('Uncredited (Dub)', {}), ('Unknown (Remix)', {})]),
    ]
    albums = []
    for group_index, (album, tracks) in enumerate(groups):
        directory = root/'library'/'Solo'/album
        directory.mkdir(parents=True)
        rows = []
        for index, (title, existing) in enumerate(tracks):
            ext = '.mp3' if group_index == 3 else '.flac'
            path = directory/f'{index+1:02}. {title}{ext}'
            metadata = {'title':title,'artist':'Solo','album':album,'album_artist':'Solo','comment':'preserve this synthetic fixture comment', **existing}
            if group_index in (0,4): metadata['MUSICBRAINZ_ALBUMID'] = MB if group_index == 0 else CONFLICT
            if ext == '.mp3': metadata.update({'ARTISTS':'Solo','EXTRA_A':'first','ALBUMARTISTS':'Solo','EXTRA_B':'last'})
            command = ['ffmpeg','-v','error','-f','lavfi','-i',f'sine=frequency={330+group_index*60+index*23}:duration=4','-c:a','libmp3lame' if ext=='.mp3' else 'flac']
            for key,value in metadata.items(): command += ['-metadata',f'{key}={value}']
            subprocess.run(command+[str(path)],check=True)
            before = read(path)
            expected = dict(before['tags'])
            expected.update(discnumber=['1'], tracknumber=[existing.get('track',str(index+1))])
            if group_index == 0 and index > 0: expected.update(date=['2007'],genre=['Rock'])
            rows.append({'path':str(path),'before':before,'expected':expected})
        if group_index == 1:
            (directory/'Sessions (Night Remix)简介.txt').write_bytes('2021年04月07日Solo发行专辑《Sessions (Night Remix)》。 private operator note'.encode('gb18030'))
        albums.append({'name':album,'path':str(directory),'tracks':rows})
    manifest = {'root':str(root),'library':str(root/'library'),'albums':albums,'syntheticAudio':True,'fullRunAllowed':False}
    (root/'manifest.json').write_text(json.dumps(manifest,ensure_ascii=False,indent=2)+'\n')
    return manifest

if __name__ == '__main__':
    mode, target = sys.argv[1:3]
    print(json.dumps(prepare(pathlib.Path(target)) if mode=='prepare' else read(pathlib.Path(target)),ensure_ascii=False))
