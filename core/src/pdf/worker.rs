//! The PDFium background worker: 3-document LRU cache, priority render queue, interactive and background command lanes, and command handlers.

mod page_cache;

use super::*;
pub(super) use page_cache::{DOC_CACHE_CAPACITY, PAGE_TEXT_CACHE_CAPACITY, lru_get_or_insert_with};
use page_cache::{FileStamp, PageTextCache, file_stamp, search_cached_page_text};
use std::sync::mpsc::{Receiver, TryRecvError};

/// Largest render scale for a page region (pixels per point, ~576 dpi).
const REGION_MAX_SCALE: f32 = 8.0;

/// `region` intersected with a `page_w × page_h` page, or `None` when nothing
/// of it is on the page (or it is degenerate).
pub(super) fn clamp_region(
    region: PageRegion,
    page_w: f32,
    page_h: f32,
) -> Option<(f32, f32, f32, f32)> {
    let finite = [region.x, region.y, region.width, region.height]
        .iter()
        .all(|v| v.is_finite());
    if !finite {
        return None;
    }
    let left = region.x.max(0.0);
    let top = region.y.max(0.0);
    let right = (region.x + region.width).min(page_w);
    let bottom = (region.y + region.height).min(page_h);
    (right - left >= 1.0 && bottom - top >= 1.0).then_some((left, top, right - left, bottom - top))
}

pub(super) struct Worker<'a> {
    pub(super) pdfium: &'a Pdfium,
    pub(super) documents: VecDeque<(String, PdfDocument<'a>)>,
    /// Size and modification time of each cached document's file when it was
    /// loaded: a file replaced on disk is loaded again, not served stale.
    stamps: std::collections::HashMap<String, FileStamp>,
    /// Stamp-validated LRU of extracted page text + char boxes so repeat
    /// searches, selection hit-tests, and cross-ref previews skip PDFium.
    pub(super) page_text_cache: PageTextCache,
    /// Commands someone is waiting on to draw the screen: renders, sizes,
    /// links, the visible pages' text. Always served before `background`.
    pub(super) interactive: VecDeque<PdfCommand>,
    /// Whole-document work (outline recovery, reference scans, search). Kept
    /// behind interactive work so a render never waits for a scan.
    pub(super) background: VecDeque<PdfCommand>,
    pub(super) receiver: Receiver<PdfCommand>,
    pub(super) priority_receiver: Receiver<PriorityRender>,
    pub(super) visible_range: std::sync::Arc<std::sync::Mutex<Option<(u16, u16, String)>>>,
}

impl<'a> Worker<'a> {
    pub(super) fn new(
        pdfium: &'a Pdfium,
        receiver: Receiver<PdfCommand>,
        priority_receiver: Receiver<PriorityRender>,
        visible_range: std::sync::Arc<std::sync::Mutex<Option<(u16, u16, String)>>>,
    ) -> Self {
        Self {
            pdfium,
            documents: VecDeque::with_capacity(DOC_CACHE_CAPACITY),
            stamps: std::collections::HashMap::new(),
            page_text_cache: PageTextCache::new(PAGE_TEXT_CACHE_CAPACITY),
            interactive: VecDeque::new(),
            background: VecDeque::new(),
            receiver,
            priority_receiver,
            visible_range,
        }
    }

    pub(super) fn run(&mut self) {
        loop {
            // Take everything already sent, so a render that arrived behind a
            // background job still goes first.
            while let Ok(queued) = self.receiver.try_recv() {
                self.enqueue(queued);
            }
            let next = self
                .interactive
                .pop_front()
                .or_else(|| self.background.pop_front());
            let cmd = match next {
                Some(cmd) => cmd,
                None => match self.receiver.recv() {
                    Ok(cmd) => {
                        self.enqueue(cmd);
                        continue;
                    }
                    Err(_) => break,
                },
            };

            self.drain_priority();
            self.handle_command(cmd);
        }
    }

    /// File a command into its lane.
    pub(super) fn enqueue(&mut self, cmd: PdfCommand) {
        if cmd.is_background() {
            self.background.push_back(cmd);
        } else {
            self.interactive.push_back(cmd);
        }
    }

    pub(super) fn handle_command(&mut self, cmd: PdfCommand) {
        match cmd {
            PdfCommand::Wake => {}
            PdfCommand::PageCount(path, resp) => {
                let _ = resp.send(self.page_count(&path));
            }
            PdfCommand::ExtractText(path, resp) => {
                let _ = resp.send(self.extract_text(&path));
            }
            PdfCommand::PageSizes(path, resp) => {
                let _ = resp.send(self.page_sizes(&path));
            }
            PdfCommand::RenderPage(path, index, scale, resp) => {
                let _ = resp.send(self.render_page(&path, index, scale));
            }
            PdfCommand::GetToc(path, resp) => {
                let _ = resp.send(self.get_toc(&path));
            }
            PdfCommand::GetReferences(path, resp) => {
                let _ = resp.send(self.get_references(&path));
            }
            PdfCommand::GetEmbeddedToc(path, resp) => {
                let _ = resp.send(self.get_embedded_toc(&path));
            }
            PdfCommand::GetLinks(path, index, resp) => {
                let _ = resp.send(self.get_links(&path, index));
            }
            PdfCommand::SearchText(path, query, regex, match_case, resp) => {
                let _ = resp.send(self.search_text(&path, &query, regex, match_case));
            }
            PdfCommand::RenderLinkPreview(path, index, dest_y, target_width_px, resp) => {
                let _ = resp.send(self.render_link_preview(&path, index, dest_y, target_width_px));
            }
            PdfCommand::RenderRegion(path, index, region, target_width_px, resp) => {
                let _ = resp.send(self.render_region(&path, index, region, target_width_px));
            }
            PdfCommand::GetPageText(path, index, resp)
            | PdfCommand::GetPageTextBackground(path, index, resp) => {
                let _ = resp.send(self.get_page_text(&path, index));
            }
            PdfCommand::Attachments(request) => self.serve_attachments(request),
            PdfCommand::RecoverToc(path, page_texts, resp) => {
                let _ = resp.send(
                    self.open_document(&path)
                        .map(|doc| recover_toc(doc, &page_texts)),
                );
            }
        }
    }

    pub(super) fn drain_priority(&mut self) {
        while let Ok(mut priority) = self.priority_receiver.try_recv() {
            while let Ok(newer) = self.priority_receiver.try_recv() {
                // Superseded, not failed: the caller must not report an error.
                let _ = priority.resp.send(Err(PdfError::Skipped));
                priority = newer;
            }
            let res = self.render_cached(&priority.path, priority.page_index, priority.scale);
            let _ = priority.resp.send(res);
        }
    }

    pub(super) fn open_document(&mut self, path: &str) -> PdfResult<&PdfDocument<'a>> {
        let stamp = file_stamp(path);
        if self.stamps.get(path) != stamp.as_ref() {
            self.documents.retain(|(cached, _)| cached != path);
            self.page_text_cache.invalidate_path(path);
        }
        let documents = &self.documents;
        self.stamps
            .retain(|cached, _| cached == path || documents.iter().any(|(p, _)| p == cached));
        match stamp {
            Some(stamp) => self.stamps.insert(path.to_string(), stamp),
            None => self.stamps.remove(path),
        };
        let pdfium = self.pdfium;
        lru_get_or_insert_with(&mut self.documents, DOC_CACHE_CAPACITY, path, || {
            pdfium
                .load_pdf_from_file(path, None)
                .map_err(pdf_load_error)
        })
    }

    fn is_outside_visible_window(&self, path: &str, index: u16) -> bool {
        let Ok(range_lock) = self.visible_range.lock() else {
            return false;
        };
        let Some((start, end, ref range_path)) = *range_lock else {
            return false;
        };
        if range_path != path {
            return false;
        }
        let buffered_start = start.saturating_sub(2);
        let buffered_end = end.saturating_add(2);
        index < buffered_start || index > buffered_end
    }

    pub(super) fn page_count(&mut self, path: &str) -> PdfResult<u16> {
        let doc = self.open_document(path)?;
        Ok(doc.pages().len() as u16)
    }

    pub(super) fn extract_text(&mut self, path: &str) -> PdfResult<String> {
        let doc = self.open_document(path)?;
        let mut text = String::new();
        for page in doc.pages().iter() {
            if let Ok(tp) = page.text() {
                text.push_str(&tp.all());
                text.push('\n');
            }
        }
        Ok(text)
    }

    pub(super) fn page_sizes(&mut self, path: &str) -> PdfResult<Vec<(f32, f32)>> {
        let doc = self.open_document(path)?;
        let pages = doc.pages();
        // Sizes straight from the page tree: loading every page object just
        // to read its box made opening a long PDF visibly slower.
        let mut sizes = Vec::with_capacity(pages.len() as usize);
        let mut fallback = (612.0, 792.0);
        for index in 0..pages.len() {
            if let Ok(rect) = pages.page_size(index) {
                fallback = (rect.width().value, rect.height().value);
            }
            sizes.push(fallback);
        }
        Ok(sizes)
    }

    pub(super) fn render_page(
        &mut self,
        path: &str,
        index: u16,
        scale: f32,
    ) -> PdfResult<DynamicImage> {
        if self.is_outside_visible_window(path, index) {
            return Err(PdfError::Skipped);
        }
        self.render_cached(path, index, scale)
    }

    pub(super) fn render_cached(
        &mut self,
        path: &str,
        index: u16,
        scale: f32,
    ) -> PdfResult<DynamicImage> {
        let doc = self.open_document(path)?;
        render_page_from_document(doc, index, scale)
    }

    pub(super) fn get_toc(&mut self, path: &str) -> PdfResult<(Vec<TocEntry>, bool)> {
        let doc = self.open_document(path)?;
        let embedded = embedded_toc(doc);
        if !embedded.is_empty() {
            return Ok((embedded, false));
        }
        let page_texts = build_all_page_texts(doc);
        Ok((recover_toc(doc, &page_texts), true))
    }

    pub(super) fn get_references(
        &mut self,
        path: &str,
    ) -> PdfResult<Vec<crate::references::ReferenceLink>> {
        let doc = self.open_document(path)?;
        let page_texts = build_all_page_texts(doc);
        let embedded = embedded_toc(doc);
        let toc = if embedded.is_empty() {
            recover_toc(doc, &page_texts)
        } else {
            embedded
        };
        Ok(crate::references::resolve_references(&page_texts, &toc))
    }

    pub(super) fn get_embedded_toc(&mut self, path: &str) -> PdfResult<Vec<TocEntry>> {
        let doc = self.open_document(path)?;
        Ok(embedded_toc(doc))
    }

    pub(super) fn get_links(&mut self, path: &str, index: u16) -> PdfResult<Vec<LinkInfo>> {
        let doc = self.open_document(path)?;
        let pages = doc.pages();
        if i32::from(index) >= pages.len() {
            return Err(PdfError::Other("Page out of bounds".to_string()));
        }
        let page = pages
            .get(index as i32)
            .map_err(|e| PdfError::Other(e.to_string()))?;
        let page_height = page.height().value;
        let to_view = super::geometry::PageToView::for_page(&page);
        let mut links = Vec::new();
        for link in page.links().iter() {
            let Ok(rect) = link.rect() else {
                continue;
            };
            // Displayed box, then to the top-left origin `LinkInfo` uses.
            let view = to_view.rect(
                rect.left().value,
                rect.bottom().value,
                rect.right().value,
                rect.top().value,
            );
            let bbox = PdfRect {
                y: page_height - (view.y + view.height),
                ..view
            };
            let (dest_page, dest_y, uri) = resolve_link_target(&link, page_height);
            links.push(LinkInfo {
                bbox,
                dest_page,
                dest_y,
                uri,
            });
        }
        Ok(links)
    }

    pub(super) fn search_text(
        &mut self,
        path: &str,
        query: &str,
        regex: bool,
        match_case: bool,
    ) -> PdfResult<Vec<PdfSearchMatch>> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let pattern = if regex {
            query.to_string()
        } else {
            regex::escape(query)
        };
        let re = regex::RegexBuilder::new(&pattern)
            .case_insensitive(!match_case)
            .build()
            .map_err(|err| PdfError::Other(format!("Invalid PDF search regex: {err}")))?;
        let _ = self.open_document(path)?;
        let stamp = file_stamp(path);
        let Some(doc_idx) = self.documents.iter().rposition(|(p, _)| p == path) else {
            return Err(PdfError::Other("PDF document was not loaded".to_string()));
        };
        let page_count = self.documents[doc_idx].1.pages().len();
        let mut matches = Vec::new();

        for index in 0..page_count {
            if self.is_channel_disconnected() {
                return Err(PdfError::WorkerGone);
            }
            let page_idx = index as u16;
            let page_hits = if let Some(s) = stamp
                && let Some(cached) = self.page_text_cache.get(path, page_idx, s)
            {
                search_cached_page_text(cached, &re)
            } else {
                let page_text = {
                    let doc = &self.documents[doc_idx].1;
                    let page = doc
                        .pages()
                        .get(index)
                        .map_err(|e| PdfError::Other(e.to_string()))?;
                    build_page_text(&page, page_idx)?
                };
                let hits = search_cached_page_text(&page_text, &re);
                if let Some(s) = stamp {
                    self.page_text_cache.insert(path, page_idx, s, page_text);
                }
                hits
            };
            for hit in page_hits {
                matches.push(hit);
                if matches.len() >= PDF_SEARCH_MATCH_LIMIT {
                    break;
                }
            }
            if matches.len() >= PDF_SEARCH_MATCH_LIMIT {
                break;
            }
            // PDFium is single-threaded, so yield to the newest priority render
            // after each 8-page chunk without losing our open document cache.
            if index % 8 == 7 || index + 1 == page_count {
                drain_priority_from_cache(self.pdfium, &self.documents, &self.priority_receiver);
            }
        }
        Ok(matches)
    }

    fn is_channel_disconnected(&mut self) -> bool {
        loop {
            match self.receiver.try_recv() {
                Ok(cmd) => self.enqueue(cmd),
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => {
                    return self.interactive.is_empty() && self.background.is_empty();
                }
            }
        }
    }

    pub(super) fn render_link_preview(
        &mut self,
        path: &str,
        index: u32,
        dest_y: Option<f32>,
        target_width_px: u32,
    ) -> PdfResult<LinkPreviewResult> {
        let doc = self.open_document(path)?;
        let page = doc
            .pages()
            .get(index as i32)
            .map_err(|e| PdfError::Other(e.to_string()))?;
        let page_w = page.width().value.max(1.0);
        let scale = (target_width_px as f32 / page_w).clamp(1.5, 6.0);
        let full_width = (page.width().value * scale) as i32;
        let full_height = (page.height().value * scale) as i32;
        let render_config = PdfRenderConfig::new()
            .set_target_width(full_width)
            .set_target_height(full_height);
        let bitmap = page
            .render_with_config(&render_config)
            .map_err(|e| PdfError::Other(e.to_string()))?;
        let dynamic_image = bitmap
            .as_image()
            .map_err(|e| PdfError::Other(e.to_string()))?;

        let (result_image, center_ratio) = match dest_y {
            Some(y) => {
                let window_h_px = ((PREVIEW_WINDOW_PT * scale).round() as u32).max(1);
                let center_px = y * scale;
                let win_top = center_px - window_h_px as f32 / 2.0;
                let page_rgba = dynamic_image.to_rgba8();
                let mut canvas = image::RgbaImage::from_pixel(
                    full_width as u32,
                    window_h_px,
                    image::Rgba([255, 255, 255, 255]),
                );
                image::imageops::overlay(&mut canvas, &page_rgba, 0, (-win_top).round() as i64);
                (image::DynamicImage::ImageRgba8(canvas), 0.5)
            }
            None => (dynamic_image, 0.0),
        };

        let mut buf = std::io::Cursor::new(Vec::new());
        result_image
            .write_to(&mut buf, image::ImageFormat::Png)
            .map_err(|e| PdfError::Other(e.to_string()))?;
        Ok(LinkPreviewResult {
            image_data: buf.into_inner(),
            center_ratio,
        })
    }

    pub(super) fn render_region(
        &mut self,
        path: &str,
        index: u16,
        region: PageRegion,
        target_width_px: u32,
    ) -> PdfResult<RegionImage> {
        let doc = self.open_document(path)?;
        let pages = doc.pages();
        if i32::from(index) >= pages.len() {
            return Err(PdfError::Other(format!(
                "Page {} is past the end",
                index + 1
            )));
        }
        let page = pages
            .get(i32::from(index))
            .map_err(|e| PdfError::Other(e.to_string()))?;
        let (page_w, page_h) = (page.width().value.max(1.0), page.height().value.max(1.0));
        let Some((x, y, w, h)) = clamp_region(region, page_w, page_h) else {
            return Err(PdfError::Other(
                "The crop lies outside the page".to_string(),
            ));
        };
        // The page is rendered whole and the region cut out of it; the scale is
        // capped so a tiny crop cannot ask for a gigantic page bitmap.
        let scale = (target_width_px as f32 / w).clamp(1.0, REGION_MAX_SCALE);
        let full_w = (page_w * scale).round() as i32;
        let full_h = (page_h * scale).round() as i32;
        let bitmap = page
            .render_with_config(
                &PdfRenderConfig::new()
                    .set_target_width(full_w)
                    .set_target_height(full_h),
            )
            .map_err(|e| PdfError::Other(e.to_string()))?;
        let page_rgba = bitmap
            .as_image()
            .map_err(|e| PdfError::Other(e.to_string()))?
            .to_rgba8();
        let px = |v: f32, max: u32| ((v * scale).round().max(0.0) as u32).min(max);
        let (left, top) = (px(x, page_rgba.width()), px(y, page_rgba.height()));
        let right = px(x + w, page_rgba.width())
            .max(left + 1)
            .min(page_rgba.width());
        let bottom = px(y + h, page_rgba.height())
            .max(top + 1)
            .min(page_rgba.height());
        let crop =
            image::imageops::crop_imm(&page_rgba, left, top, right - left, bottom - top).to_image();
        Ok(RegionImage {
            width: crop.width(),
            height: crop.height(),
            rgba: crop.into_raw(),
        })
    }

    pub(super) fn get_page_text(&mut self, path: &str, index: u16) -> PdfResult<PdfPageText> {
        let stamp = file_stamp(path);
        if let Some(s) = stamp
            && let Some(cached) = self.page_text_cache.get(path, index, s)
        {
            return Ok(cached.clone());
        }
        let page_text = {
            let doc = self.open_document(path)?;
            let pages = doc.pages();
            if i32::from(index) >= pages.len() {
                return Err(PdfError::Other("Page index out of bounds".to_string()));
            }
            let page = pages
                .get(index as i32)
                .map_err(|e| PdfError::Other(e.to_string()))?;
            build_page_text(&page, index)?
        };
        if let Some(s) = stamp {
            self.page_text_cache
                .insert(path, index, s, page_text.clone());
        }
        Ok(page_text)
    }
}

pub(super) fn render_page_from_document(
    doc: &PdfDocument<'_>,
    index: u16,
    scale: f32,
) -> PdfResult<DynamicImage> {
    let pages = doc.pages();
    if i32::from(index) >= pages.len() {
        return Err(PdfError::Other("Page index out of bounds".to_string()));
    }
    let page = pages
        .get(index as i32)
        .map_err(|e| PdfError::Other(format!("Failed to get page: {e:?}")))?;

    let render_config = PdfRenderConfig::new()
        .set_target_width((page.width().value * scale) as i32)
        .set_target_height((page.height().value * scale) as i32);

    let bitmap = page
        .render_with_config(&render_config)
        .map_err(|e| PdfError::Other(format!("Failed to render page: {e:?}")))?;

    bitmap
        .as_image()
        .map_err(|e| PdfError::Other(format!("Failed to convert to image: {e:?}")))
}

fn resolve_link_target(
    link: &PdfLink<'_>,
    page_h: f32,
) -> (Option<u32>, Option<f32>, Option<String>) {
    let mut dest_page = None;
    let mut dest_y = None;
    let mut uri = None;
    if let Some(action) = link.action() {
        match action {
            PdfAction::Uri(ref uri_action) => uri = uri_action.uri().ok(),
            PdfAction::LocalDestination(ref local) => {
                if let Ok(dest) = local.destination() {
                    let (p, y) = extract_destination_coords(&dest, page_h);
                    dest_page = p;
                    dest_y = y;
                }
            }
            _ => {}
        }
    }
    if dest_page.is_none()
        && uri.is_none()
        && let Some(dest) = link.destination()
    {
        let (p, y) = extract_destination_coords(&dest, page_h);
        dest_page = p;
        if dest_y.is_none() {
            dest_y = y;
        }
    }
    (dest_page, dest_y, uri)
}

fn extract_destination_coords(
    dest: &PdfDestination<'_>,
    page_h: f32,
) -> (Option<u32>, Option<f32>) {
    let page = dest.page_index().ok().map(|i| i as u32);
    let y = match dest.view_settings() {
        Ok(PdfDestinationViewSettings::SpecificCoordinatesAndZoom(_, Some(y_pts), _))
        | Ok(PdfDestinationViewSettings::FitPageHorizontallyToWindow(Some(y_pts)))
        | Ok(PdfDestinationViewSettings::FitBoundsHorizontallyToWindow(Some(y_pts))) => {
            Some(page_h - y_pts.value)
        }
        _ => None,
    };
    (page, y)
}

fn drain_priority_from_cache(
    pdfium: &Pdfium,
    documents: &VecDeque<(String, PdfDocument<'_>)>,
    priority_receiver: &Receiver<PriorityRender>,
) {
    while let Ok(mut priority) = priority_receiver.try_recv() {
        while let Ok(newer) = priority_receiver.try_recv() {
            let _ = priority.resp.send(Err(PdfError::Skipped));
            priority = newer;
        }
        let rendered =
            if let Some((_, cached)) = documents.iter().rev().find(|(p, _)| p == &priority.path) {
                render_page_from_document(cached, priority.page_index, priority.scale)
            } else {
                pdfium
                    .load_pdf_from_file(&priority.path, None)
                    .map_err(pdf_load_error)
                    .and_then(|other| {
                        render_page_from_document(&other, priority.page_index, priority.scale)
                    })
            };
        let _ = priority.resp.send(rendered);
    }
}
