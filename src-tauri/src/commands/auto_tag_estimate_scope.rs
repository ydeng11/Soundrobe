//! Native evidence scopes for model estimates on partially identified mixed programs.
use super::*;

#[derive(Clone)]
struct Reference<'a> {
    track: usize,
    field: Field,
    bound: &'a RecordingSource,
    values: Vec<String>,
    interpretations: &'static [&'static str],
    source: Value,
}

impl Reference<'_> {
    fn public(&self, id: usize) -> Value {
        let mut source = self.source.clone();
        if let Some(fields) = source.as_object_mut() {
            for key in [
                "title",
                "format",
                "disambiguation",
                "recordingId",
                "seconds",
            ] {
                fields.remove(key);
            }
            fields.retain(|_, value| !value.is_null());
        }
        let mut public = json!({"ref":id,"track":self.track,"field":self.field,"values":self.values,"source":source});
        if !self.interpretations.is_empty() {
            public["interpretations"] = json!(self.interpretations);
        }
        public
    }
}

#[derive(Clone, Default)]
pub(super) struct Scope<'a> {
    slots: BTreeMap<(usize, Field), (&'a RecordingSource, Vec<Value>)>,
    references: Vec<Reference<'a>>,
    untimed_live_slots: BTreeSet<usize>,
    contextual_slots: BTreeSet<(usize, Field)>,
    version_genre_refs: BTreeSet<usize>,
    inactive_version_genre_refs: BTreeSet<usize>,
}

pub(super) struct Decision {
    pub(super) value: Option<String>,
    pub(super) receipt: Value,
}

fn role(title: Option<&str>) -> Option<&'static str> {
    let title = title?;
    ["live", "instrumental"]
        .into_iter()
        .find(|&role| recording_program::version_base(title, role).is_some())
}

pub(super) fn mixed_arrangements(request: &LookupRequest) -> bool {
    ["live", "instrumental"].into_iter().all(|expected| {
        request
            .tracks
            .iter()
            .any(|track| role(track.title.as_deref()) == Some(expected))
    })
}

fn jazz_medley(title: &str) -> bool {
    let title = recording_program::version_base(title, "live").unwrap_or(title);
    let key = choice::song_key(title);
    key == "jazz medley" || key.ends_with(" jazz medley")
}

fn source(program: &Value, row: &Value, kind: &str) -> Value {
    let catalog = &row["catalogOccurrence"];
    json!({"kind":kind,"provider":program["provider"],"releaseId":program["releaseId"],
        "recordingId":row["recordingId"],"medium":catalog["medium"],"position":catalog["position"],
        "format":catalog["format"],"date":program["date"],"title":row["title"],
        "disambiguation":catalog["disambiguation"],"seconds":row["seconds"]})
}

fn occurrences<'a>(program: &'a Value, key: &str, index: usize) -> impl Iterator<Item = &'a Value> {
    program[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |row| row["track"] == index)
}

fn programme_genres(shortlist: &[Value], program: &Value) -> (BTreeSet<String>, Vec<Value>) {
    let identity = |title: &Value| title.as_str().map(normalized_release_identity);
    let mut genres = BTreeSet::new();
    let mut sources = Vec::new();
    for candidate in shortlist.iter().filter(|r| r["provider"] == "discogs") {
        if candidate["catalogRows"]["complete"] != true
            || !identity(&candidate["title"])
                .zip(identity(&program["program"]))
                .is_some_and(|(a, b)| !a.is_empty() && a == b)
            || !candidate["artist"]
                .as_str()
                .zip(program["performer"].as_str())
                .is_some_and(|(a, b)| exact_artist_identity(a, b))
        {
            continue;
        }
        let labels = ["genres", "styles"].into_iter().flat_map(|field| {
            candidate["catalogRows"][field]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|label| safe_text(label.as_str()))
        });
        let mut found = false;
        for label in labels {
            genres.insert(label.to_owned());
            genres.extend(programme_genre_family(label).map(str::to_owned));
            found = true;
        }
        if found {
            sources.push(json!({"provider":"discogs","releaseId":candidate["releaseId"]}));
        }
    }
    (genres, sources)
}

impl<'a> Scope<'a> {
    pub(super) fn new(
        groups: &'a [Group],
        request: &LookupRequest,
        programs: &[&Value],
        shortlist: &[Value],
    ) -> Self {
        let tracks = groups
            .iter()
            .flat_map(|group| &group.tracks)
            .collect::<Vec<_>>();
        let roles = tracks
            .iter()
            .map(|track| role(track.data.title.as_deref()))
            .collect::<Vec<_>>();
        if !roles.contains(&Some("live"))
            || !roles.contains(&Some("instrumental"))
            || !programs.iter().any(|p| {
                p["tracks"]
                    .as_array()
                    .is_some_and(|r| !r.is_empty() && r.len() < tracks.len())
            })
        {
            return Self::default();
        }

        let mut scope = Self::default();
        for (index, (track, requested)) in tracks.iter().zip(&request.tracks).enumerate() {
            let mut matched = programs
                .iter()
                .flat_map(|program| {
                    occurrences(program, "tracks", index).map(move |row| (*program, row))
                })
                .collect::<Vec<_>>();
            matched.sort_by_key(|(program, _)| {
                (program["date"].as_str(), program["releaseId"].as_str())
            });
            let leads = programs
                .iter()
                .flat_map(|program| {
                    occurrences(program, "cutLeads", index)
                        .map(move |row| source(program, row, "live-occurrence"))
                })
                .collect::<Vec<_>>();
            let matched_ids = matched
                .iter()
                .filter_map(|(_, row)| row["recordingId"].as_str())
                .collect::<BTreeSet<_>>();
            for field in [Field::Year, Field::Genre] {
                if !field.present(&track.data) {
                    scope
                        .slots
                        .insert((index, field), (&track.bound, leads.clone()));
                }
            }
            // Model options are valid only for the same source-bound inventory
            // that will later supply the WriteQueue's input hash.
            if requested.source.as_ref() != Some(&track.bound) || matched_ids.len() > 1 {
                continue;
            }
            if matched.is_empty() && !leads.is_empty() {
                scope.untimed_live_slots.insert(index);
            }
            if let Some((program, row)) = matched.first().filter(|_| matched_ids.len() == 1) {
                let live = program["scope"] == "live_occurrence_estimate_only";
                let kind = if live {
                    "live-occurrence"
                } else {
                    "recording-program"
                };
                if scope.slots.contains_key(&(index, Field::Year)) {
                    if let Some(year) = program["year"].as_str() {
                        scope.references.push(Reference {
                            track: index,
                            field: Field::Year,
                            bound: &track.bound,
                            values: vec![year.to_owned()],
                            interpretations: if live {
                                &["recording-first-release"]
                            } else {
                                &["program", "recording-first-release"]
                            },
                            source: source(program, row, kind),
                        });
                    }
                }
                if scope.slots.contains_key(&(index, Field::Genre)) {
                    let (mut genres, mut classifications) = programme_genres(shortlist, program);
                    if roles[index] == Some("instrumental") {
                        genres.insert("Instrumental".to_owned());
                        // Pop and other library genre conventions can come from
                        // a tagged peer only when it belongs to this exact program.
                        for (peer, other) in tracks
                            .iter()
                            .enumerate()
                            .filter(|(p, _)| roles[*p] == roles[index])
                        {
                            if occurrences(program, "tracks", peer).next().is_some() {
                                if let Some(genre) = safe_text(other.data.genre.as_deref()) {
                                    if genres.insert(genre.to_owned()) {
                                        classifications.push(json!({"peerTrack":peer}));
                                    }
                                }
                            }
                        }
                    }
                    if !genres.is_empty() {
                        let mut evidence = source(program, row, kind);
                        evidence["classificationSources"] = json!(classifications);
                        scope.references.push(Reference {
                            track: index,
                            field: Field::Genre,
                            bound: &track.bound,
                            values: genres.into_iter().collect(),
                            interpretations: &[],
                            source: evidence,
                        });
                    }
                }
            }
            // An explicit same-arrangement label can justify a library genre
            // even if the compatible performance lead cannot time the exact cut.
            if scope.slots.contains_key(&(index, Field::Genre))
                && track.data.title.as_deref().is_some_and(jazz_medley)
            {
                let evidence = matched
                    .iter()
                    .find(|(_, row)| row["title"].as_str().is_some_and(jazz_medley))
                    .map(|(program, row)| source(program, row, "explicit-arrangement"))
                    .or_else(|| {
                        let mut lead = leads
                            .iter()
                            .find(|lead| lead["title"].as_str().is_some_and(jazz_medley))?
                            .clone();
                        lead["kind"] = json!("explicit-arrangement");
                        Some(lead)
                    });
                if let Some(evidence) = evidence {
                    scope.references.push(Reference {
                        track: index,
                        field: Field::Genre,
                        bound: &track.bound,
                        values: vec!["Jazz".into()],
                        interpretations: &[],
                        source: evidence,
                    });
                }
            }
        }
        scope
    }

    pub(super) fn needs_year_reference(&self, track: usize) -> bool {
        self.needs_live_program_reference(track, Field::Year)
    }

    pub(super) fn needs_live_program_reference(&self, track: usize, field: Field) -> bool {
        self.untimed_live_slots.contains(&track)
            && self.slots.contains_key(&(track, field))
            && !self.references.iter().any(|row| row.track == track && row.field == field)
    }

    pub(super) fn add_video_program_year(&mut self, context: &video_program_context::YearContext) {
        let field = Field::Year;
        if !self.needs_year_reference(context.track) {
            return;
        }
        let (bound, _) = &self.slots[&(context.track, field)];
        self.references.push(Reference {
            track: context.track,
            field,
            bound,
            values: vec![context.year.clone()],
            interpretations: &["program"],
            source: context.source.clone(),
        });
    }

    pub(super) fn add_live_program_references(&mut self, context: &field_sources::distributor_live_program::Context) {
        let mut add = |field, values, interpretations, source| {
            if self.needs_live_program_reference(context.track, field) {
                let (bound, _) = &self.slots[&(context.track, field)];
                self.references.push(Reference { track:context.track, field, bound, values, interpretations, source });
            }
        };
        add(Field::Year, vec![context.year.clone()], &["program"][..], context.source.clone());
        if let Some((values, source)) = &context.style {
            add(Field::Genre, values.clone(), &[], source.clone());
        }
    }

    pub(super) fn requires_reference(&self, track: usize, field: Field) -> bool {
        self.slots.contains_key(&(track, field))
    }

    pub(super) fn add_public_year_contexts(&mut self, contexts: &[year_context::Context<'a>]) {
        let tracks: BTreeSet<_> = contexts.iter().map(|context| context.track).collect();
        for track in tracks {
            if self.requires_reference(track, Field::Year) {
                continue;
            }
            let mut sources = contexts.iter().filter(|context| context.track == track);
            let Some(first) = sources.next() else { continue; };
            if sources.clone().any(|context| context.bound != first.bound || context.year != first.year) {
                let leads = std::iter::once(first).chain(sources).map(|context| json!({
                    "kind":"conflicting_public_circulation_years",
                    "url":context.source["url"],"published":context.source["published"]
                })).collect();
                self.slots.insert((track, Field::Year), (first.bound, leads));
                continue;
            }
            self.slots.insert((track, Field::Year), (first.bound, Vec::new()));
            self.references.extend(std::iter::once(first).chain(sources).map(|context| Reference {
                track,
                field: Field::Year,
                bound: context.bound,
                values: vec![context.year.clone()],
                interpretations: &[year_context::INTERPRETATION],
                source: context.source.clone(),
            }));
        }
    }

    pub(super) fn hold_unavailable_version_genres(&mut self, targets: &[(usize, &'a RecordingSource)]) {
        for &(track,bound) in targets {
            self.slots.entry((track,Field::Genre)).or_insert_with(||(bound,vec![json!({"kind":"unavailable_version_classification"})]));
            self.contextual_slots.insert((track,Field::Genre));
        }
    }

    pub(super) fn add_version_genres(&mut self, contexts: &[version_genre_context::Context<'a>]) {
        for track in contexts.iter().map(|context|context.track).collect::<BTreeSet<_>>() {
            // Existing publisher/programme classifications are equal authorities
            // for this field; adopting version evidence must not bypass them.
            self.version_genre_refs.extend(self.references.iter().enumerate()
                .filter(|(_,row)|row.track==track && row.field==Field::Genre).map(|(id,_)|id));
            for context in contexts.iter().filter(|context|context.track==track) {
                self.version_genre_refs.insert(self.references.len());
                self.references.push(Reference { track, field:Field::Genre, bound:context.bound,
                    values:context.values.clone(), interpretations:&[], source:context.source.clone() });
            }
            let sources = self.version_genre_refs.iter().copied().filter(|&id|self.references[id].track==track).collect::<Vec<_>>();
            let first=&self.references[sources[0]];
            // Only a proved homogeneous arrangement programme outranks a mixed
            // release family. Other contextual sources remain equal authorities.
            let catalog_scope=|row:&Reference<'_>,scope:&str| row.source["kind"]=="version-genre"
                && row.source["provider"]=="discogs" && row.source["classificationScope"]==scope;
            let homogeneous=sources.iter().any(|&id|catalog_scope(&self.references[id],
                "homogeneous_same_remixer_programme_family_estimate_not_original_pressing"));
            let leading=sources.iter().copied().filter(|&id|!homogeneous || !catalog_scope(&self.references[id],
                "compatible_arrangement_release_family_estimate_not_original_pressing")).collect::<Vec<_>>();
            let compatible=self.references[leading[0]].values.iter().filter(|value|
                sources.iter().all(|&id|self.references[id].bound==first.bound)
                    && leading.iter().all(|&id|self.references[id].values.iter().any(|other|
                        normalized_genre_phrase(value)==normalized_genre_phrase(other)))).cloned().collect::<Vec<_>>();
            let conflicts=if compatible.is_empty() { sources.iter().map(|&id|json!({
                "kind":"conflicting_version_classifications","ref":id,"source":self.references[id].source,"values":self.references[id].values
            })).collect() } else { Vec::new() };
            self.slots.insert((track, Field::Genre), (first.bound, conflicts));
            self.contextual_slots.insert((track, Field::Genre));
            for id in sources {
                self.inactive_version_genre_refs.insert(id);
                if !compatible.is_empty() && leading.contains(&id) {
                    // Keep each source's values intact for audit; eligibility
                    // additionally requires agreement with all active siblings.
                    self.inactive_version_genre_refs.remove(&id);
                }
            }
        }
    }

    // Only file-bound, producer-verified references enter this fallback. A different
    // year on any other validated context for this file keeps the decision open.
    pub(super) fn documented_track_year(&self, track: usize, instrumental: bool) -> Option<(&str, String)> {
        let mut refs = self.references.iter().filter(|r| r.track == track && r.field == Field::Year);
        let proof = refs.clone().find(|r| r.source["kind"] == "licensed-track-occurrence"
            || instrumental && r.source["kind"] == "distributor-program")?;
        let [value] = proof.values.as_slice() else { return None; };
        if !refs.all(|r| r.values.as_slice() == proof.values.as_slice()) { return None; }
        let url = if proof.source["provider"] == "apple" {
            format!("https://music.apple.com/album/{}?i={}", proof.source["collectionId"].as_str()?, proof.source["sourceId"].as_str()?)
        } else {
            format!("https://www.kuwo.cn/play_detail/{}", proof.source["sourceRowId"].as_str()?)
        };
        Some((value, url))
    }

    // The proof dates the recording or a commercial occurrence, not the owned
    // edition, so it is offered for review. A held main-scope decision stays held.
    pub(super) fn documented_year_suggestion(&self, track: usize, instrumental: bool, scoped_decision: bool)
        -> Option<(&str, String, fields::Suggestion)> {
        if scoped_decision { return None; }
        let (year, url) = self.documented_track_year(track, instrumental)?;
        let explanation = format!("A catalogue date matched to this file's audio ({url}) dates the recording or a commercial release, not necessarily the edition you own.");
        let suggestion = fields::Suggestion::model_estimate(Field::Year, json!(year), None, &explanation)?;
        Some((year, url, suggestion))
    }

    pub(super) fn add_ordinary_year_contexts(
        &mut self,
        groups: &'a [Group],
        request: &LookupRequest,
        diagnostics: &[Value],
        cache: &crate::state::sqlite::CacheState,
    ) {
        use crate::infra::hash::Sha256;
        let tracks: Vec<_> = groups.iter().flat_map(|group| &group.tracks).collect();
        let mut rows = Vec::new();
        for diagnostic in diagnostics {
            match diagnostic["stage"].as_str() {
                Some("album_first_licensed_context" | "album_first_circulation_context") =>
                    rows.extend(diagnostic["evidence"]["contexts"].as_array().into_iter().flatten()),
                Some("album_first_public_release_context") => rows.extend(
                    diagnostic["evidence"]["contexts"].as_array().into_iter().flatten()
                        .flat_map(|context| context["yearBindings"].as_array().into_iter().flatten())),
                Some("album_first_recording_program_context") => rows.extend(
                    diagnostic["evidence"]["contexts"].as_array().into_iter().flatten()
                        .flat_map(|program| program["tracks"].as_array().into_iter().flatten())),
                Some("album_first_source_context") => {
                    let program = &diagnostic["program"];
                    if let Some(programs) = program["programs"].as_array() {
                        rows.extend(programs.iter().flat_map(|program| program["localBindings"].as_array().into_iter().flatten()));
                    } else {
                        rows.extend(program["localBindings"].as_array().into_iter().flatten());
                    }
                }
                _ => (),
            }
        }
        let preserved = self.slots.keys().copied().collect::<BTreeSet<_>>();
        let mut seen = BTreeSet::new();
        let source_index = |input: &RecordingSource| {
            let mut matches = tracks.iter().enumerate().filter(|(index, track)|
                &track.bound == input && request.tracks.get(*index).and_then(|track| track.source.as_ref()) == Some(input));
            let (index, _) = matches.next()?;
            matches.next().is_none().then_some(index)
        };
        for row in rows {
            let input = serde_json::from_value::<RecordingSource>(row["inputSource"].clone()).ok();
            let pointer = &row["nativeYearReceipt"];
            let key = pointer["cacheKey"].as_str();
            let receipt = key.filter(|_| pointer["cacheScope"] == YEAR_RECEIPT_SCOPE)
                .and_then(|key| cache.release_detail(YEAR_RECEIPT_SCOPE, key)
                    .filter(|receipt| format!("{:x}", Sha256::digest(receipt.to_string().as_bytes())) == key));
            let retained_input = receipt.as_ref().and_then(|receipt| serde_json::from_value::<RecordingSource>(receipt["input"].clone()).ok());
            // A tampered row cannot hide its original known target and reopen
            // scalar fallback. Both paths still require exact captured identity.
            let declared_index = input.as_ref().and_then(source_index);
            let index = retained_input.as_ref().and_then(source_index).or(declared_index);
            let Some(index) = index.or_else(|| input.is_none().then(|| row["track"].as_u64()
                .and_then(|index| usize::try_from(index).ok()).filter(|index| *index < tracks.len())).flatten()) else { continue; };
            if let Some(declared) = declared_index.filter(|declared| *declared != index
                && !Field::Year.present(&tracks[*declared].data) && !preserved.contains(&(*declared, Field::Year))) {
                self.slots.entry((declared, Field::Year)).or_insert((&tracks[declared].bound, Vec::new()));
                self.contextual_slots.insert((declared, Field::Year));
            }
            if Field::Year.present(&tracks[index].data) || preserved.contains(&(index, Field::Year)) { continue; }
            self.slots.entry((index, Field::Year)).or_insert((&tracks[index].bound, Vec::new()));
            self.contextual_slots.insert((index, Field::Year));
            let (Some(key), Some(receipt)) = (key, receipt) else { continue; };
            let interpretation: &'static [&'static str] = match receipt["source"]["kind"].as_str() {
                Some("licensed-recording-year" | "recording-program-year") => &["recording-first-release"],
                Some("circulation-recording-year") => &["documented-circulation"],
                Some("public-commercial-report" | "licensed-track-occurrence") => &["commercial-release"],
                Some("distributor-cohort-program-year" | "distributor-program") => &["program"],
                _ => continue,
            };
            if input.as_ref() != Some(&tracks[index].bound)
                || receipt["input"] != row["inputSource"] || receipt["row"] != year_receipt_row(row)
                || receipt["interpretation"].as_str() != Some(interpretation[0])
                || receipt["proof"].is_null()
                || RecordingSource::capture(&tracks[index].bound.path).ok().as_ref() != Some(&tracks[index].bound) {
                continue;
            }
            let Some(year) = receipt["year"].as_str().filter(|year| year.len() == 4
                && year.parse::<i32>().is_ok_and(|year| (1900..=time::OffsetDateTime::now_utc().year()).contains(&year))) else { continue; };
            if !seen.insert((index, key)) || self.references.len() >= 240 { continue; }
            self.references.push(Reference { track: index, field: Field::Year, bound: &tracks[index].bound,
                values: vec![year.to_owned()], interpretations: interpretation, source: receipt["source"].clone() });
        }
    }

    pub(super) fn has_tasks(&self) -> bool {
        !self.slots.is_empty()
    }

    pub(super) fn mark_tasks(&self, tasks: &mut [Value]) {
        for task in tasks {
            if let Some(fields) = task.as_object_mut() {
                fields.remove("referenceRequired");
                fields.remove("refs");
            }
            if let (Some(track), Ok(field)) = (
                task["track"].as_u64(),
                serde_json::from_value(task["field"].clone()),
            ) {
                if self.requires_reference(track as usize, field) {
                    task["referenceRequired"] = json!(true);
                    // Preserve unaffected genre packets; expose IDs only when historical
                    // genre references have become ineligible and need disambiguation.
                    if field == Field::Year || field == Field::Genre && self.inactive_version_genre_refs.iter()
                        .any(|&id|self.references[id].track==track as usize) {
                        task["refs"] = json!(self.references.iter().enumerate()
                            .filter(|(id, row)| row.track == track as usize && row.field == field
                                && !self.inactive_version_genre_refs.contains(id))
                            .map(|(id, _)| id).collect::<Vec<_>>());
                    }
                }
            }
        }
    }

    pub(super) fn public(&self) -> Vec<Value> {
        self.references
            .iter()
            .enumerate()
            .map(|(id, row)| row.public(id))
            .collect()
    }

    pub(super) fn validate(
        &self,
        result: &Recommendation,
        album: Option<&str>,
        groups: &[Group],
    ) -> BTreeMap<(usize, Field), Decision> {
        self.slots.iter().map(|(&(track, field), (bound, leads))| {
            let (mut value, mut reference, mut interpretation, mut accepted_source) = (None, None, None, None);
            let absent = if leads.iter().any(|lead| lead["kind"] == "unavailable_version_classification") {
                "no_validated_same_version_classification"
            } else if leads.iter().any(|lead| lead["kind"] == "conflicting_version_classifications") {
                "conflicting_version_classifications"
            } else if leads.iter().any(|lead| lead["kind"] == "conflicting_public_circulation_years") {
                "conflicting_public_circulation_years"
            } else if !leads.is_empty() { "no_compatible_timed_cut" } else { "no_same_field_evidence" };
            let reason = (|| {
                if field == Field::Year {
                    let mut rows = result.track_years.iter().filter(|row| row.track == track);
                    let Some(row) = rows.next() else { return "omitted_recommendation"; };
                    if rows.next().is_some() { return "duplicate_recommendation"; }
                    reference = row.reference.as_ref();
                    interpretation = row.interpretation.as_deref();
                    if row.year.is_none() { return "explicit_hold"; }
                    value = track_year_estimate(row, album, groups);
                } else {
                    let mut rows = result.track_genres.iter().filter(|row| row.track == track);
                    let Some(row) = rows.next() else { return "omitted_recommendation"; };
                    if rows.next().is_some() { return "duplicate_recommendation"; }
                    reference = row.reference.as_ref();
                    if row.genre.is_none() { return "explicit_hold"; }
                    value = safe_text(row.genre.as_deref()).map(str::to_owned);
                }
                let Some(value) = value.as_deref() else { return "invalid_estimate"; };
                let Some(reference) = reference else {
                    return if self.references.iter().any(|r| r.track == track && r.field == field) {
                        "missing_reference"
                    } else { absent };
                };
                let Some(row) = reference.as_u64().and_then(|n| usize::try_from(n).ok())
                    .and_then(|id| self.references.get(id)) else { return "unknown_reference"; };
                if row.track != track || row.bound != *bound { return "wrong_track_reference"; }
                if row.field != field { return "wrong_field_reference"; }
                if reference.as_u64().is_some_and(|id|self.inactive_version_genre_refs.contains(&(id as usize))) {
                    return "inactive_version_classification_reference";
                }
                if !row.interpretations.is_empty() && !interpretation.is_some_and(|v| row.interpretations.contains(&v)) {
                    return "unsupported_date_interpretation";
                }
                let allowed = match field {
                    Field::Year => row.values.iter().any(|v| value == v),
                    _ => row.values.iter().any(|v| normalized_genre_phrase(value) == normalized_genre_phrase(v)),
                };
                if !allowed { return "unsupported_value"; }
                if self.version_genre_refs.iter().filter(|id|!self.inactive_version_genre_refs.contains(id))
                    .map(|&id|&self.references[id]).any(|other|other.track==track && other.field==field
                        && !other.values.iter().any(|v|normalized_genre_phrase(value)==normalized_genre_phrase(v))) {
                    return "conflicting_version_classifications";
                }
                if (self.contextual_slots.contains(&(track, field)) || matches!(row.source["kind"].as_str(), Some("public-named-version-circulation" | "public-dated-version-programme" | "version-genre" | "distributor-program" | "licensed-backing-style")))
                    && RecordingSource::capture(&row.bound.path).ok().as_ref() != Some(row.bound)
                {
                    return "stale_source";
                }
                accepted_source = Some(&row.source);
                "accepted"
            })();
            let accepted = reason == "accepted";
            let mut receipt = json!({"track":track,"field":field,"reason":reason,"ref":reference.and_then(Value::as_i64),
                "value":value,"interpretation":safe_text(interpretation),"source":accepted_source,"cutLeads":leads});
            if self.contextual_slots.contains(&(track,field)) { receipt["contextualScope"]=json!(true); }
            if accepted && (self.contextual_slots.contains(&(track, field)) || matches!(receipt["source"]["kind"].as_str(), Some("public-named-version-circulation" | "public-dated-version-programme" | "version-genre" | "distributor-program" | "licensed-backing-style"))) {
                receipt["inputSha256"] = json!(bound.content_sha256());
            }
            ((track, field), Decision { value:if accepted { value } else { None }, receipt })
        }).collect()
    }
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    #[test]
    fn public_reference_reuses_catalog_rows_without_duplicating_the_native_proof() {
        let root = crate::commands::auto_tag::tests::temp_root();
        let path = root.join("bound.bin");
        std::fs::write(&path, b"local binding stays native").unwrap();
        let bound = RecordingSource::capture(&path).unwrap();
        let proof = json!({"kind":"live-occurrence","provider":"musicbrainz","releaseId":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "medium":2,"position":4,"date":"2009-11-23","recordingId":"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
            "title":"Song".repeat(100),"format":"CD","disambiguation":"live concert ".repeat(30),"seconds":96.893});
        let reference = Reference {
            track: 3,
            field: Field::Year,
            bound: &bound,
            values: vec!["2009".into()],
            interpretations: &["recording-first-release"],
            source: proof.clone(),
        };
        let public = reference.public(7);
        assert_eq!(
            reference.source, proof,
            "retain complete title/version/recording proof for native validation and the receipt"
        );
        for key in [
            "kind",
            "provider",
            "releaseId",
            "medium",
            "position",
            "date",
        ] {
            assert_eq!(
                public["source"][key], proof[key],
                "preserve the exact public catalog occurrence: {key}"
            );
        }
        for key in [
            "title",
            "format",
            "disambiguation",
            "recordingId",
            "seconds",
        ] {
            assert!(
                public["source"].get(key).is_none(),
                "field refs must reuse the catalog/context rows: {key}"
            );
        }
        assert!(
            public.to_string().len() + 600 < proof.to_string().len(),
            "duplicated track prose can exhaust the ordinary 54 KB packet before any model call"
        );
        assert!(!public.to_string().contains("bound.bin"));
    }

    fn ordinary_fixture(count: usize) -> (Vec<Group>, LookupRequest, crate::state::sqlite::CacheState) {
        let root = crate::commands::auto_tag::tests::temp_root();
        let tracks = (0..count).map(|index| {
            let path = root.join(format!("{index}.bin"));
            std::fs::write(&path, format!("independent source {index}")).unwrap();
            let mut data = crate::commands::tracks::unreadable_track_data(&path, 0, format!("Song {index}"));
            data.title = Some(format!("Song {index}")); data.duration = 200.0;
            Track { bound: RecordingSource::capture(&path).unwrap(), data }
        }).collect::<Vec<_>>();
        let request = LookupRequest { tracks: tracks.iter().map(|track| TrackCandidate {
            source: Some(track.bound.clone()), ..Default::default()
        }).collect(), ..Default::default() };
        let cache = crate::state::sqlite::CacheState::new_in(root.join("cache")); assert!(cache.initialize(None));
        (vec![Group { path: root, tracks }], request, cache)
    }

    fn ordinary_row(bound: &RecordingSource, year: &str, kind: OrdinaryYearKind,
        cache: &crate::state::sqlite::CacheState) -> Value {
        let mut row = json!({"track":0,"sourceRowId":"row-17","title":"Independent fixture","date":format!("{year}-01-17")});
        assert!(bind_year_context(&mut row, bound, year, kind,
            json!({"provider":"fixture","sourceRowId":"row-17","date":format!("{year}-01-17")}),
            json!({"native":"validated producer fixture"}), cache));
        row
    }

    fn ordinary_diagnostic(rows: Vec<Value>) -> Value {
        json!({"stage":"album_first_source_context","program":{"localBindings":rows}})
    }

    #[test]
    fn documented_track_year_requires_a_bound_occurrence_and_a_single_supported_year() {
        let (groups, request, cache) = ordinary_fixture(2);
        let input = &groups[0].tracks[0].bound;
        let mut row = json!({"track":0,"title":"Single version"});
        assert!(bind_year_context(&mut row,input,"2003",OrdinaryYearKind::LicensedOccurrence,
            json!({"provider":"apple","collectionId":"789","sourceId":"654"}),json!({"preview":"matched"}),&cache));
        let mut scope = Scope::default();
        scope.add_ordinary_year_contexts(&groups,&request,&[ordinary_diagnostic(vec![row.clone()])],&cache);
        assert_eq!(scope.documented_track_year(0,false).map(|x|x.0),Some("2003"));
        assert!(scope.documented_track_year(1,false).is_none(),"a sibling cannot borrow the matched excerpt");
        let rival=ordinary_row(input,"2004",OrdinaryYearKind::RecordingProgram,&cache);
        let mut conflict=Scope::default();
        conflict.add_ordinary_year_contexts(&groups,&request,&[ordinary_diagnostic(vec![row,rival])],&cache);
        assert!(conflict.documented_track_year(0,false).is_none(),"different bound years need interpretation");
    }

    // A matched catalogue date proves the recording or a commercial occurrence, not the
    // edition the library holds (the replay found 2003/2004 against library 2011/2017),
    // so it may only be offered for review. A main-scope year decision that was held
    // must keep the slot closed rather than be filled by this fallback.
    #[test]
    fn documented_year_is_a_review_suggestion_and_a_held_scoped_year_keeps_it_closed() {
        let (groups, request, cache) = ordinary_fixture(1);
        let input = &groups[0].tracks[0].bound;
        let mut row = json!({"track":0,"title":"Single version"});
        assert!(bind_year_context(&mut row,input,"2003",OrdinaryYearKind::LicensedOccurrence,
            json!({"provider":"apple","collectionId":"789","sourceId":"654"}),json!({"preview":"matched"}),&cache));
        let mut scope = Scope::default();
        scope.add_ordinary_year_contexts(&groups,&request,&[ordinary_diagnostic(vec![row])],&cache);
        let (year, url, suggestion) = scope.documented_year_suggestion(0, false, false).unwrap();
        assert_eq!((year, url.as_str()), ("2003", "https://music.apple.com/album/789?i=654"));
        let suggestion = serde_json::to_value(&suggestion).unwrap();
        assert_eq!(suggestion["value"], "2003");
        assert!(suggestion["confidence"].is_null(), "no model confidence is invented");
        assert!(suggestion["explanation"].as_str().unwrap().contains(&url), "the reviewer can open the source");
        assert!(scope.documented_year_suggestion(0, false, true).is_none(), "a held scoped decision stays held");
    }

    // Only an instrumental may use its own distributor program row; a vocal file must not
    // take a date from a program row, and the Kuwo row is cited by its own id.
    #[test]
    fn distributor_program_year_is_offered_only_for_an_instrumental() {
        let (groups, request, cache) = ordinary_fixture(1);
        let input = &groups[0].tracks[0].bound;
        let mut row = json!({"track":0,"sourceRowId":"59308461","title":"Song (Instrumental)","date":"2003-10-28"});
        assert!(bind_year_context(&mut row,input,"2003",OrdinaryYearKind::DistributorAsset,
            json!({"provider":"kuwo","sourceRowId":"59308461","date":"2003-10-28"}),json!({"asset":"matched"}),&cache));
        let mut scope = Scope::default();
        scope.add_ordinary_year_contexts(&groups,&request,&[ordinary_diagnostic(vec![row])],&cache);
        assert!(scope.documented_year_suggestion(0, false, false).is_none(), "a vocal cannot use a program row");
        let (year, url, _) = scope.documented_year_suggestion(0, true, false).unwrap();
        assert_eq!((year, url.as_str()), ("2003", "https://www.kuwo.cn/play_detail/59308461"));
    }

    #[test]
    fn ordinary_year_cross_track_context_must_not_be_accepted() {
        let (groups, request, cache) = ordinary_fixture(3);
        let rows = vec![ordinary_row(&groups[0].tracks[0].bound,"2009",OrdinaryYearKind::DistributorCohort,&cache),
            ordinary_row(&groups[0].tracks[1].bound,"2008",OrdinaryYearKind::RecordingProgram,&cache),
            ordinary_row(&groups[0].tracks[1].bound,"2009",OrdinaryYearKind::DistributorCohort,&cache)];
        let mut scope = Scope::new(&groups, &request, &[], &[]);
        scope.add_ordinary_year_contexts(&groups,&request,&[ordinary_diagnostic(rows)],&cache);
        assert!(scope.requires_reference(0,Field::Year));assert!(!scope.requires_reference(0,Field::Genre));
        assert!(!scope.requires_reference(2,Field::Year),"truly unscoped contextual knowledge fallback remains authorized");
        let answer = |rows| serde_json::from_value::<Recommendation>(json!({"discOrder":[],"trackGenres":[],"year":"2008","trackYears":rows})).unwrap();
        let row = |year, interpretation, reference| json!({"track":0,"year":year,"interpretation":interpretation,"ref":reference,
            "basis":"Recording program context for Satellites from I Am Sasha Fierce supports 2008."});
        let wrong = answer(json!([row("2008","recording-first-release",Value::Null)]));
        assert_eq!(track_year_estimate(&wrong.track_years[0],Some("A Gift From A Virgo"),&groups).as_deref(),Some("2008"),
            "the exact captured answer's unscoped predicate is insufficient");
        assert_eq!(scope.validate(&wrong,Some("A Gift From A Virgo"),&groups)[&(0,Field::Year)].receipt["reason"],"missing_reference");
        for (rows,reason) in [(json!([row("2008","recording-first-release",json!(1))]),"wrong_track_reference"),
            (json!([row("2009","program",json!(2))]),"wrong_track_reference"),
            (json!([row("2008","program",json!(0))]),"unsupported_value"),
            (json!([row("2009","recording-first-release",json!(0))]),"unsupported_date_interpretation"),
            (json!([row("2009","program",Value::Null)]),"missing_reference"),
            (json!([{"track":0,"year":null,"interpretation":"program","ref":null,"basis":"held"}]),"explicit_hold"),
            (json!([row("2009","program",json!(0)),row("2009","program",json!(0))]),"duplicate_recommendation"),
            (json!([]),"omitted_recommendation")] {
            let decisions=scope.validate(&answer(rows),Some("A Gift From A Virgo"),&groups);
            assert_eq!(decisions[&(0,Field::Year)].receipt["reason"],reason);assert!(decisions[&(0,Field::Year)].value.is_none());
        }
        let accepted=scope.validate(&answer(json!([row("2009","program",json!(0))])),Some("A Gift From A Virgo"),&groups);
        assert_eq!(accepted[&(0,Field::Year)].value.as_deref(),Some("2009"));
        assert_eq!(accepted[&(0,Field::Year)].receipt["inputSha256"],groups[0].tracks[0].bound.content_sha256());
        let own=answer(json!([{"track":1,"year":"2008","interpretation":"recording-first-release","ref":1,"basis":"Its own dated recording row"}]));
        assert_eq!(scope.validate(&own,Some("Sessions"),&groups)[&(1,Field::Year)].value.as_deref(),Some("2008"));
    }

    #[test]
    fn ordinary_year_native_receipts_bind_exact_sources_and_fail_closed_without_borrowing_hashes() {
        let (groups,request,cache)=ordinary_fixture(3);
        let row=ordinary_row(&groups[0].tracks[2].bound,"2012",OrdinaryYearKind::CirculationRecording,&cache);
        let mut scope=Scope::default();scope.add_ordinary_year_contexts(&groups,&request,&[ordinary_diagnostic(vec![row.clone()])],&cache);
        assert_eq!(scope.public()[0]["track"],2,"acquisition-local zero must join to full-request two by exact source identity");
        assert!(!scope.requires_reference(0,Field::Year));
        let public=public_year_context(json!({"albumContext":[{"localBindings":[row.clone()]}],
            "licensedRecordingContexts":[row.clone()],"recordingContexts":[row.clone()],
            "recordingProgramContexts":[{"tracks":[row.clone()]}]}),&request);
        assert_eq!(public["albumContext"][0]["localBindings"][0]["track"],2);
        let text=public.to_string();for private in ["inputSource","nativeYearReceipt",groups[0].tracks[2].bound.content_sha256(),".bin"] {
            assert!(!text.contains(private),"private binding must never reach any model packet leaf: {private}");
        }
        let key=row["nativeYearReceipt"]["cacheKey"].as_str().unwrap();
        let original_receipt=cache.release_detail(YEAR_RECEIPT_SCOPE,key).unwrap();
        for change in ["missing-receipt","forged-row","forged-receipt","wrong-identity","forged-cache"] {
            let mut forged=row.clone();
            match change {
                "missing-receipt"=>{forged.as_object_mut().unwrap().remove("nativeYearReceipt");},
                "forged-row"=>forged["date"]=json!("2013-01-17"),
                "forged-receipt"=>forged["nativeYearReceipt"]["cacheKey"]=json!("unminted"),
                "forged-cache"=>{let mut invalid=original_receipt.clone();invalid["input"]=json!(groups[0].tracks[1].bound);
                    cache.set_release_detail(YEAR_RECEIPT_SCOPE,key,&invalid).unwrap();},
                _=>forged["inputSource"]=json!(groups[0].tracks[1].bound),
            }
            let mut held=Scope::default();held.add_ordinary_year_contexts(&groups,&request,&[ordinary_diagnostic(vec![forged])],&cache);
            assert!(held.requires_reference(2,Field::Year),"even a tampered source identity must preserve the original cached target hold");assert!(held.public().is_empty(),"{change}");
            if change=="wrong-identity" {assert!(held.requires_reference(1,Field::Year),"foreign declared context cannot influence an unscoped scalar estimate");}
            cache.set_release_detail(YEAR_RECEIPT_SCOPE,key,&original_receipt).unwrap();
        }
        let mut preserved=Scope::default();preserved.slots.insert((2,Field::Year),(&groups[0].tracks[2].bound,Vec::new()));
        let mut foreign=row.clone();foreign["inputSource"]=json!(groups[0].tracks[1].bound);
        preserved.add_ordinary_year_contexts(&groups,&request,&[ordinary_diagnostic(vec![foreign])],&cache);
        assert!(preserved.requires_reference(1,Field::Year),"a stronger scope on the original target cannot hide the foreign declared target hold");
        std::fs::write(&groups[0].tracks[2].bound.path,b"changed source").unwrap();
        let answer:Recommendation=serde_json::from_value(json!({"discOrder":[],"trackGenres":[],"trackYears":[{"track":2,"year":"2012",
            "interpretation":"documented-circulation","ref":0,"basis":"Compatible published version"}]})).unwrap();
        assert_eq!(scope.validate(&answer,Some("Independent Sessions"),&groups)[&(2,Field::Year)].receipt["reason"],"stale_source");
        let mut held=Scope::default();held.add_ordinary_year_contexts(&groups,&request,&[ordinary_diagnostic(vec![row])],&cache);
        assert!(held.requires_reference(2,Field::Year));assert!(held.public().is_empty());
    }

    #[test]
    fn ordinary_year_commercial_report_survives_a_different_program_era_without_becoming_pressing_truth() {
        let(groups,request,cache)=ordinary_fixture(2);
        let programme=ordinary_row(&groups[0].tracks[0].bound,"2008",OrdinaryYearKind::DistributorCohort,&cache);
        let commercial=ordinary_row(&groups[0].tracks[0].bound,"2011",OrdinaryYearKind::PublicCommercial,&cache);
        let foreign=ordinary_row(&groups[0].tracks[1].bound,"2011",OrdinaryYearKind::PublicCommercial,&cache);
        let diagnostics=[ordinary_diagnostic(vec![programme]),json!({"stage":"album_first_public_release_context",
            "evidence":{"contexts":[{"yearBindings":[commercial.clone(),foreign]}]}})];
        let mut scope=Scope::default();scope.add_ordinary_year_contexts(&groups,&request,&diagnostics,&cache);
        assert_eq!(scope.public().len(),3,"credible date interpretations remain individually selectable, not cross-edition consensus");
        let answer=|reference,interpretation|serde_json::from_value::<Recommendation>(json!({"discOrder":[],"trackGenres":[],
            "trackYears":[{"track":0,"year":"2011","interpretation":interpretation,"ref":reference,"basis":"Dated label commercial report; related programme remains alternative"}]})).unwrap();
        assert_eq!(scope.validate(&answer(json!(1),"commercial-release"),Some("Sessions"),&groups)[&(0,Field::Year)].value.as_deref(),Some("2011"));
        for(reference,interpretation,reason)in [(json!(2),"commercial-release","wrong_track_reference"),
            (Value::Null,"commercial-release","missing_reference"),(json!(1),"program","unsupported_date_interpretation")] {
            assert_eq!(scope.validate(&answer(reference,interpretation),Some("Sessions"),&groups)[&(0,Field::Year)].receipt["reason"],reason);
        }
        let mut stronger=Scope::default();stronger.slots.insert((0,Field::Year),(&groups[0].tracks[0].bound,Vec::new()));
        stronger.references.push(Reference{track:0,field:Field::Year,bound:&groups[0].tracks[0].bound,
            values:vec!["2014".into()],interpretations:&["documented-circulation"],source:json!({"kind":"existing-public-year"})});
        stronger.add_ordinary_year_contexts(&groups,&request,&diagnostics,&cache);
        assert_eq!(stronger.public().iter().filter(|row|row["track"]==0).count(),1,"an existing typed public-year scope retains precedence");
        assert_eq!(stronger.public()[0]["values"],json!(["2014"]));
        let mut missing=commercial;missing.as_object_mut().unwrap().remove("nativeYearReceipt");
        let mut held=Scope::default();held.add_ordinary_year_contexts(&groups,&request,&[json!({"stage":"album_first_public_release_context",
            "evidence":{"contexts":[{"yearBindings":[missing]}]}})],&cache);
        assert!(held.requires_reference(0,Field::Year));assert!(held.public().is_empty());
    }

    #[test]
    fn ordinary_year_reference_budget_keeps_all_holds_and_never_orphans_task_ids() {
        let(groups,request,cache)=ordinary_fixture(60);
        let mut rows=Vec::new();
        for round in 0..5 {
            for track in &groups[0].tracks {
                rows.push(ordinary_row(&track.bound,&(2000+round).to_string(),OrdinaryYearKind::RecordingProgram,&cache));
            }
        }
        let mut scope=Scope::default();scope.add_ordinary_year_contexts(&groups,&request,&[ordinary_diagnostic(rows)],&cache);
        let public=scope.public();assert_eq!(public.len(),240);
        let mut tasks=(0..60).map(|track|json!({"track":track,"field":"year"})).collect::<Vec<_>>();scope.mark_tasks(&mut tasks);
        for task in tasks {
            assert_eq!(task["referenceRequired"],true);
            for reference in task["refs"].as_array().unwrap() {
                let row=&public[reference.as_u64().unwrap()as usize];assert_eq!(row["track"],task["track"]);
            }
        }
    }

    fn wynn_fixture() -> Value {
        serde_json::from_str(include_str!("../../../test/fixtures/tauri/album-context/wynn-reference-binding.json")).unwrap()
    }

    async fn wynn_groups() -> (PathBuf, Vec<Group>) {
        let root = crate::commands::auto_tag::tests::temp_root();
        let album = root.join("Synthetic Quartet/Reference Binding");
        let queue = WriteQueue::default();
        for track in 0..19 {
            super::super::paired_tests::make_track(&queue, &album, &format!("{track:02} Song"),
                "Reference Binding", "Synthetic Quartet", 1, false).await;
        }
        let (groups, _) = inventory(&album, &queue).unwrap();
        (root, groups)
    }

    fn wynn_scope<'a>(groups: &'a [Group], fixture: &Value) -> Scope<'a> {
        let tracks: Vec<_> = groups.iter().flat_map(|group| &group.tracks).collect();
        let mut scope = Scope::default();
        for row in fixture["references"].as_array().unwrap() {
            let track = row["track"].as_u64().unwrap() as usize;
            let field: Field = serde_json::from_value(row["field"].clone()).unwrap();
            let interpretations: &'static [&'static str] = match row["interpretations"].as_array() {
                Some(rows) if rows.len() == 2 => &["program", "recording-first-release"],
                Some(rows) if rows[0] == "program" => &["program"],
                Some(_) => &["recording-first-release"],
                None => &[],
            };
            scope.slots.insert((track, field), (&tracks[track].bound, Vec::new()));
            scope.references.push(Reference { track, field, bound: &tracks[track].bound,
                values: serde_json::from_value(row["values"].clone()).unwrap(),
                interpretations, source: row["source"].clone() });
        }
        scope
    }

    #[tokio::test]
    async fn wynn_reference_retained_foreign_ids_still_hold_sixteen_years() {
        let (_, groups) = wynn_groups().await;
        let fixture = wynn_fixture();
        let scope = wynn_scope(&groups, &fixture);
        assert_eq!(json!(scope.public()), fixture["references"], "global identities and occurrence order stay unchanged");
        let response: Recommendation = serde_json::from_value(fixture["response"].clone()).unwrap();
        let decisions = scope.validate(&response, Some("Reference Binding"), &groups);
        for (field, reason, count) in [(Field::Year, "wrong_track_reference", 16),
            (Field::Year, "accepted", 3), (Field::Genre, "accepted", 19)] {
            assert_eq!(decisions.iter().filter(|((_, f), d)| *f == field && d.receipt["reason"] == reason).count(), count);
        }
        assert_eq!(decisions[&(1, Field::Year)].receipt["ref"], 3);
        assert_eq!(decisions[&(2, Field::Year)].receipt["ref"], 5);
        assert_eq!(decisions[&(1, Field::Year)].value, None, "never retarget an invalid model reference");
    }

    #[tokio::test]
    async fn wynn_reference_year_tasks_expose_opaque_global_ids_for_their_own_field() {
        let (_, groups) = wynn_groups().await;
        let fixture = wynn_fixture();
        let scope = wynn_scope(&groups, &fixture);
        let original = scope.public();
        let mut tasks = fixture["tasks"].as_array().unwrap().clone();
        scope.mark_tasks(&mut tasks);
        for task in &tasks {
            let track = task["track"].as_u64().unwrap() as usize;
            let field: Field = serde_json::from_value(task["field"].clone()).unwrap();
            if field == Field::Year && scope.requires_reference(track, field) {
                let expected: Vec<_> = original.iter().filter(|row| row["track"] == track && row["field"] == "year")
                    .map(|row| row["ref"].clone()).collect();
                assert_eq!(task["refs"], json!(expected), "year task {track} must expose its exact eligible global IDs");
            } else {
                assert!(task.get("refs").is_none(), "genre and unscoped tasks keep their existing packet contract");
            }
        }
        for (track, expected) in [(1, json!([33])), (2, json!([3])), (18, json!([31]))] {
            assert_eq!(tasks.iter().find(|row| row["track"] == track && row["field"] == "year").unwrap()["refs"], expected);
        }
        assert_eq!(scope.public(), original, "projecting task IDs cannot reorder or duplicate source references");
        let before = json!(fixture["tasks"]).to_string().len();
        assert_eq!(json!(tasks).to_string().len() - before, 223, "year-only projection preserves the captured packet's narrow budget");
    }

    #[tokio::test]
    async fn wynn_reference_projection_refreshes_growth_empty_and_removed_scopes() {
        let (_, groups) = wynn_groups().await;
        let bound = &groups[0].tracks[0].bound;
        let mut scope = Scope::default();
        for field in [Field::Year, Field::Genre] { scope.slots.insert((8, field), (bound, Vec::new())); }
        scope.slots.insert((42, Field::Year), (bound, Vec::new()));
        scope.references.push(Reference { track: 8, field: Field::Genre, bound,
            values: vec!["Jazz".into()], interpretations: &[], source: json!({"kind":"arrangement"}) });
        let mut tasks = vec![json!({"track":8,"field":"year"}), json!({"track":8,"field":"genre"}),
            json!({"track":42,"field":"year"}), json!({"track":99,"field":"year","referenceRequired":true,"refs":[0]})];
        scope.mark_tasks(&mut tasks);
        assert_eq!(tasks[0]["refs"], json!([]), "required does not mean a same-field source was found");
        assert_eq!(tasks[2]["refs"], json!([]));
        assert!(tasks[1].get("refs").is_none());
        assert!(tasks[3].get("refs").is_none() && tasks[3].get("referenceRequired").is_none());
        for track in [42, 8, 42] {
            scope.references.push(Reference { track, field:Field::Year, bound, values:vec!["2010".into()],
                interpretations:&["program"], source:json!({"kind":"recording-program"}) });
        }
        scope.mark_tasks(&mut tasks);
        assert_eq!(tasks[0]["refs"], json!([2]), "global IDs need not be contiguous or equal the track index");
        assert_eq!(tasks[2]["refs"], json!([1,3]), "keep every eligible occurrence in its original order");
        scope.slots.remove(&(8, Field::Year));
        scope.mark_tasks(&mut tasks);
        assert!(tasks[0].get("refs").is_none() && tasks[0].get("referenceRequired").is_none());
        assert_eq!(tasks[1]["referenceRequired"], true);
    }

    #[tokio::test]
    async fn wynn_reference_validation_keeps_same_year_foreign_and_invalid_sources_held() {
        let (_, groups) = wynn_groups().await;
        let fixture = wynn_fixture();
        let mut scope = wynn_scope(&groups, &fixture);
        let year = |reference: Value, year: Value, interpretation: &str| json!({"track":0,"year":year,
            "ref":reference,"interpretation":interpretation,"basis":"Retained compatible programme"});
        let decision = |rows: Vec<Value>| {
            let response: Recommendation = serde_json::from_value(json!({"candidate":null,"genre":null,"year":"2010",
                "discOrder":[],"trackGenres":[],"trackYears":rows})).unwrap();
            scope.validate(&response, Some("Reference Binding"), &groups).remove(&(0,Field::Year)).unwrap()
        };
        for (rows, expected) in [
            (vec![year(json!(3),json!("2010"),"program")], "wrong_track_reference"),
            (vec![year(json!(1),json!("2010"),"program")], "wrong_field_reference"),
            (vec![year(json!(999),json!("2010"),"program")], "unknown_reference"),
            (vec![year(json!(0),json!("2009"),"program")], "unsupported_value"),
            (vec![year(json!(0),json!("2010"),"commercial-release")], "unsupported_date_interpretation"),
            (vec![year(Value::Null,json!("2010"),"program")], "missing_reference"),
            (vec![year(json!(0),Value::Null,"program")], "explicit_hold"),
            (vec![year(json!(0),json!("2010"),"program");2], "duplicate_recommendation"),
            (vec![], "omitted_recommendation"),
        ] {
            let result = decision(rows);
            assert_eq!(result.receipt["reason"], expected);
            assert!(result.value.is_none(), "shared year cannot bypass the per-track hold");
        }
        assert_eq!(decision(vec![year(json!(0),json!("2010"),"program")]).value.as_deref(), Some("2010"));
        scope.references[0].bound = &groups[0].tracks[1].bound;
        let response: Recommendation = serde_json::from_value(json!({"candidate":null,"genre":null,"year":null,
            "discOrder":[],"trackGenres":[],"trackYears":[year(json!(0),json!("2010"),"program")]})).unwrap();
        let result = scope.validate(&response, Some("Reference Binding"), &groups);
        assert_eq!(result[&(0,Field::Year)].receipt["reason"], "wrong_track_reference", "same track number cannot override a different bound file");
        scope.references[0].bound = &groups[0].tracks[0].bound;
        let mut no_sources = scope.clone();
        no_sources.references.clear();
        let response: Recommendation = serde_json::from_value(json!({"candidate":null,"genre":null,"year":"2010",
            "discOrder":[],"trackGenres":[],"trackYears":[year(Value::Null,json!("2010"),"program")]})).unwrap();
        assert_eq!(no_sources.validate(&response, Some("Reference Binding"), &groups)[&(0,Field::Year)].receipt["reason"], "no_same_field_evidence");
        scope.references[0].source["kind"] = json!("distributor-program");
        std::fs::write(&groups[0].tracks[0].bound.path, b"changed source").unwrap();
        let response: Recommendation = serde_json::from_value(json!({"candidate":null,"genre":null,"year":null,
            "discOrder":[],"trackGenres":[],"trackYears":[year(json!(0),json!("2010"),"program")]})).unwrap();
        let result = scope.validate(&response, Some("Reference Binding"), &groups);
        assert_eq!(result[&(0,Field::Year)].receipt["reason"], "stale_source");
    }

    #[tokio::test]
    async fn version_competition_existing_programme_genre_remains_equal_and_year_ids_are_preserved() {
        let (_,groups)=wynn_groups().await;let bound=&groups[0].tracks[0].bound;let mut scope=Scope::default();
        for (field,values,interpretations) in [(Field::Year,vec!["2009".to_owned()],&["program"][..]),(Field::Genre,vec!["Pop".to_owned()],&[][..])] {
            scope.slots.insert((0,field),(bound,Vec::new()));
            scope.references.push(Reference{track:0,field,bound,values,interpretations,source:json!({"kind":"recording-program"})});
        }
        let year=scope.public()[0].clone();
        scope.add_version_genres(&[version_genre_context::Context{track:0,bound,values:vec!["Electronic".into()],source:json!({"kind":"version-genre","provider":"discogs","classificationScope":"homogeneous_same_remixer_programme_family_estimate_not_original_pressing"})}]);
        let answer:Recommendation=serde_json::from_value(json!({"discOrder":[],"trackGenres":[{"track":0,"genre":"Electronic","ref":2}],"trackYears":[{"track":0,"year":"2009","interpretation":"program","basis":"Fictional programme for native reference protection","ref":0}]})).unwrap();
        let decisions=scope.validate(&answer,Some("Reference Binding"),&groups);
        assert!(decisions[&(0,Field::Genre)].value.is_none(),"a complete remix programme cannot erase an existing compatible publisher/programme classification conflict");
        assert_eq!(scope.public()[0],year);assert_eq!(decisions[&(0,Field::Year)].value.as_deref(),Some("2009"));
    }

}
