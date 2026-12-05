# frozen_string_literal: true

# Lets a page set its whole <title> and its link-preview title.
#
# jekyll-vitepress-theme 1.14 always appends " | ZapFast" to a page's
# seo.title, so the home page's title, which already starts with the name,
# would read "ZapFast: ... | ZapFast". With `seo.full_title: true` the
# page's seo.title is used as it is, and `seo.share_title` sets og:title and
# twitter:title. This belongs in the theme; remove it once a release there
# has a page-level option.
Jekyll::Hooks.register %i[pages documents], :pre_render, priority: :low do |item, payload|
  seo = item.data['seo']
  meta = item.data['_seo']
  next unless seo.is_a?(Hash) && meta.is_a?(Hash)

  meta['title'] = meta['page_title'] if seo['full_title'] == true
  meta['share_title'] = seo['share_title'].to_s.strip if seo['share_title']
  payload['page']['_seo'] = meta if payload['page'].is_a?(Hash)
end
