CREATE TABLE `meeting_episodes` (
	`meeting_id` text NOT NULL,
	`episode_id` text NOT NULL,
	PRIMARY KEY(`meeting_id`, `episode_id`),
	FOREIGN KEY (`meeting_id`) REFERENCES `meetings`(`id`) ON UPDATE no action ON DELETE cascade,
	FOREIGN KEY (`episode_id`) REFERENCES `episodes`(`id`) ON UPDATE no action ON DELETE cascade
);
--> statement-breakpoint
CREATE TABLE `meetings` (
	`id` text PRIMARY KEY NOT NULL,
	`title` text,
	`app` text,
	`started_at` integer NOT NULL,
	`seconds` real NOT NULL,
	`system_state` text NOT NULL,
	`voices` text NOT NULL,
	`speakers_json` text NOT NULL,
	`names_json` text DEFAULT '{}' NOT NULL,
	`lines_json` text NOT NULL,
	`gaps_json` text NOT NULL,
	`summary` text,
	`decisions_json` text DEFAULT '[]' NOT NULL,
	`tasks_json` text DEFAULT '[]' NOT NULL,
	`local_only` integer DEFAULT false NOT NULL,
	`created_at` integer NOT NULL
);
--> statement-breakpoint
CREATE INDEX `meetings_started_at_idx` ON `meetings` (`started_at`);