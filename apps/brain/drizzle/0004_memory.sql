CREATE TABLE `activity` (
	`id` integer PRIMARY KEY AUTOINCREMENT NOT NULL,
	`app` text NOT NULL,
	`bundle_id` text NOT NULL,
	`title` text,
	`started_at` integer NOT NULL,
	`ended_at` integer NOT NULL
);
--> statement-breakpoint
CREATE INDEX `activity_started_at_idx` ON `activity` (`started_at`);--> statement-breakpoint
CREATE TABLE `edges` (
	`id` integer PRIMARY KEY AUTOINCREMENT NOT NULL,
	`a_id` text NOT NULL,
	`b_id` text NOT NULL,
	`kind` text DEFAULT 'co_mention' NOT NULL,
	`weight` real NOT NULL,
	`first_at` integer NOT NULL,
	`last_at` integer NOT NULL,
	FOREIGN KEY (`a_id`) REFERENCES `entities`(`id`) ON UPDATE no action ON DELETE cascade,
	FOREIGN KEY (`b_id`) REFERENCES `entities`(`id`) ON UPDATE no action ON DELETE cascade,
	CONSTRAINT "edges_order_check" CHECK("edges"."a_id" < "edges"."b_id")
);
--> statement-breakpoint
CREATE INDEX `edges_b_idx` ON `edges` (`b_id`);--> statement-breakpoint
CREATE UNIQUE INDEX `edges_pair_unique` ON `edges` (`a_id`,`b_id`,`kind`);--> statement-breakpoint
CREATE TABLE `entities` (
	`id` text PRIMARY KEY NOT NULL,
	`kind` text NOT NULL,
	`name` text NOT NULL,
	`name_norm` text NOT NULL,
	`importance` real NOT NULL,
	`pinned` integer DEFAULT false NOT NULL,
	`user_edited` integer DEFAULT false NOT NULL,
	`first_seen_at` integer NOT NULL,
	`last_seen_at` integer NOT NULL,
	`mention_count` integer DEFAULT 0 NOT NULL,
	`local_only` integer DEFAULT false NOT NULL,
	`tainted` integer DEFAULT false NOT NULL,
	`forget_at` integer,
	`access_count` integer DEFAULT 0 NOT NULL,
	`last_access_at` integer,
	`created_at` integer NOT NULL,
	`updated_at` integer NOT NULL
);
--> statement-breakpoint
CREATE INDEX `entities_kind_name_idx` ON `entities` (`kind`,`name_norm`);--> statement-breakpoint
CREATE INDEX `entities_forget_at_idx` ON `entities` (`forget_at`);--> statement-breakpoint
CREATE INDEX `entities_last_seen_at_idx` ON `entities` (`last_seen_at`);--> statement-breakpoint
CREATE TABLE `entity_aliases` (
	`entity_id` text NOT NULL,
	`alias` text NOT NULL,
	`alias_norm` text NOT NULL,
	PRIMARY KEY(`entity_id`, `alias_norm`),
	FOREIGN KEY (`entity_id`) REFERENCES `entities`(`id`) ON UPDATE no action ON DELETE cascade
);
--> statement-breakpoint
CREATE INDEX `entity_aliases_norm_idx` ON `entity_aliases` (`alias_norm`);--> statement-breakpoint
CREATE TABLE `episode_entities` (
	`episode_id` text NOT NULL,
	`entity_id` text NOT NULL,
	`count` integer DEFAULT 1 NOT NULL,
	PRIMARY KEY(`episode_id`, `entity_id`),
	FOREIGN KEY (`episode_id`) REFERENCES `episodes`(`id`) ON UPDATE no action ON DELETE cascade,
	FOREIGN KEY (`entity_id`) REFERENCES `entities`(`id`) ON UPDATE no action ON DELETE cascade
);
--> statement-breakpoint
CREATE INDEX `episode_entities_entity_idx` ON `episode_entities` (`entity_id`);--> statement-breakpoint
CREATE TABLE `episodes` (
	`id` text PRIMARY KEY NOT NULL,
	`ts` integer NOT NULL,
	`ended_at` integer NOT NULL,
	`source` text NOT NULL,
	`conversation_id` text,
	`turn_id` text,
	`first_message_id` integer,
	`last_message_id` integer,
	`title` text NOT NULL,
	`content` text NOT NULL,
	`importance` real NOT NULL,
	`pinned` integer DEFAULT false NOT NULL,
	`local_only` integer DEFAULT false NOT NULL,
	`tainted` integer DEFAULT false NOT NULL,
	`extraction` text DEFAULT 'pending' NOT NULL,
	`extraction_attempts` integer DEFAULT 0 NOT NULL,
	`next_attempt_at` integer,
	`forget_at` integer,
	`compacted_at` integer,
	`access_count` integer DEFAULT 0 NOT NULL,
	`last_access_at` integer,
	`created_at` integer NOT NULL
);
--> statement-breakpoint
CREATE INDEX `episodes_ts_idx` ON `episodes` (`ts`);--> statement-breakpoint
CREATE INDEX `episodes_extraction_idx` ON `episodes` (`extraction`,`next_attempt_at`);--> statement-breakpoint
CREATE INDEX `episodes_forget_at_idx` ON `episodes` (`forget_at`);--> statement-breakpoint
CREATE INDEX `episodes_conversation_idx` ON `episodes` (`conversation_id`,`ts`);--> statement-breakpoint
CREATE TABLE `fact_sources` (
	`fact_id` text NOT NULL,
	`episode_id` text NOT NULL,
	PRIMARY KEY(`fact_id`, `episode_id`),
	FOREIGN KEY (`fact_id`) REFERENCES `facts`(`id`) ON UPDATE no action ON DELETE cascade,
	FOREIGN KEY (`episode_id`) REFERENCES `episodes`(`id`) ON UPDATE no action ON DELETE cascade
);
--> statement-breakpoint
CREATE INDEX `fact_sources_episode_idx` ON `fact_sources` (`episode_id`);--> statement-breakpoint
CREATE TABLE `facts` (
	`id` text PRIMARY KEY NOT NULL,
	`subject_id` text NOT NULL,
	`predicate` text NOT NULL,
	`object_entity_id` text,
	`object_value` text,
	`statement` text NOT NULL,
	`level` text NOT NULL,
	`exclusive` integer NOT NULL,
	`valid_from` integer,
	`valid_to` integer,
	`recorded_at` integer NOT NULL,
	`status` text NOT NULL,
	`superseded_by` text,
	`confidence` real NOT NULL,
	`importance` real NOT NULL,
	`pinned` integer DEFAULT false NOT NULL,
	`user_edited` integer DEFAULT false NOT NULL,
	`local_only` integer DEFAULT false NOT NULL,
	`tainted` integer DEFAULT false NOT NULL,
	`extractor` text NOT NULL,
	`forget_at` integer,
	`access_count` integer DEFAULT 0 NOT NULL,
	`last_access_at` integer,
	FOREIGN KEY (`subject_id`) REFERENCES `entities`(`id`) ON UPDATE no action ON DELETE no action,
	FOREIGN KEY (`object_entity_id`) REFERENCES `entities`(`id`) ON UPDATE no action ON DELETE no action
);
--> statement-breakpoint
CREATE INDEX `facts_subject_idx` ON `facts` (`subject_id`,`predicate`,`status`);--> statement-breakpoint
CREATE INDEX `facts_object_idx` ON `facts` (`object_entity_id`);--> statement-breakpoint
CREATE INDEX `facts_recorded_at_idx` ON `facts` (`recorded_at`);--> statement-breakpoint
CREATE INDEX `facts_forget_at_idx` ON `facts` (`forget_at`);--> statement-breakpoint
CREATE TABLE `memory_docs` (
	`id` integer PRIMARY KEY AUTOINCREMENT NOT NULL,
	`kind` text NOT NULL,
	`ref_id` text NOT NULL,
	`text` text NOT NULL,
	`ts` integer NOT NULL,
	`local_only` integer DEFAULT false NOT NULL,
	`tainted` integer DEFAULT false NOT NULL,
	`embed_state` text DEFAULT 'pending' NOT NULL
);
--> statement-breakpoint
CREATE INDEX `memory_docs_embed_state_idx` ON `memory_docs` (`embed_state`);--> statement-breakpoint
CREATE INDEX `memory_docs_ts_idx` ON `memory_docs` (`ts`);--> statement-breakpoint
CREATE UNIQUE INDEX `memory_docs_ref_unique` ON `memory_docs` (`kind`,`ref_id`);--> statement-breakpoint
CREATE TABLE `merge_candidates` (
	`id` integer PRIMARY KEY AUTOINCREMENT NOT NULL,
	`entity_a` text NOT NULL,
	`entity_b` text NOT NULL,
	`score` real NOT NULL,
	`reason` text NOT NULL,
	`status` text DEFAULT 'pending' NOT NULL,
	`created_at` integer NOT NULL,
	`resolved_at` integer,
	FOREIGN KEY (`entity_a`) REFERENCES `entities`(`id`) ON UPDATE no action ON DELETE cascade,
	FOREIGN KEY (`entity_b`) REFERENCES `entities`(`id`) ON UPDATE no action ON DELETE cascade,
	CONSTRAINT "merge_candidates_order_check" CHECK("merge_candidates"."entity_a" < "merge_candidates"."entity_b")
);
--> statement-breakpoint
CREATE INDEX `merge_candidates_b_idx` ON `merge_candidates` (`entity_b`);--> statement-breakpoint
CREATE UNIQUE INDEX `merge_candidates_pair_unique` ON `merge_candidates` (`entity_a`,`entity_b`);--> statement-breakpoint
CREATE TABLE `summaries` (
	`id` text PRIMARY KEY NOT NULL,
	`period` text NOT NULL,
	`period_start` text NOT NULL,
	`period_end` integer NOT NULL,
	`content` text NOT NULL,
	`stats_json` text NOT NULL,
	`local_only` integer DEFAULT false NOT NULL,
	`tainted` integer DEFAULT false NOT NULL,
	`model` text,
	`stale` integer DEFAULT false NOT NULL,
	`suppressed` integer DEFAULT false NOT NULL,
	`created_at` integer NOT NULL
);
--> statement-breakpoint
CREATE UNIQUE INDEX `summaries_period_unique` ON `summaries` (`period`,`period_start`);--> statement-breakpoint
CREATE TABLE `summary_episodes` (
	`summary_id` text NOT NULL,
	`episode_id` text NOT NULL,
	PRIMARY KEY(`summary_id`, `episode_id`),
	FOREIGN KEY (`summary_id`) REFERENCES `summaries`(`id`) ON UPDATE no action ON DELETE cascade,
	FOREIGN KEY (`episode_id`) REFERENCES `episodes`(`id`) ON UPDATE no action ON DELETE cascade
);
--> statement-breakpoint
CREATE INDEX `summary_episodes_episode_idx` ON `summary_episodes` (`episode_id`);