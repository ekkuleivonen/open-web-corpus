import { Page, Section } from "@/components/layout/page";
import { CrawlForm } from "./crawl-form";
import { CrawlList } from "./crawl-list";

export function CrawlsScreen() {
  return (
    <Page title="Crawls" description="Ask for a site that is missing or stale, and follow your requests" sampleData>
      <div className="mx-auto max-w-3xl space-y-8 p-5">
        <Section title="Request a crawl">
          <CrawlForm />
        </Section>
        <Section title="Your crawl requests">
          <CrawlList />
        </Section>
      </div>
    </Page>
  );
}
