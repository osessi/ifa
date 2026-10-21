CREATE TABLE `notices` (
	`id` text PRIMARY KEY NOT NULL,
	`source` text NOT NULL,
	`at` integer NOT NULL,
	`importance` text NOT NULL,
	`title` text NOT NULL,
	`body` text,
	`sender` text,
	`speech_unsafe` integer DEFAULT true NOT NULL,
	`routed` text NOT NULL,
	`recap_id` text
);
--> statement-breakpoint
CREATE TABLE `recaps` (
	`id` text PRIMARY KEY NOT NULL,
	`created_at` integer NOT NULL,
	`since` integer NOT NULL,
	`until` integer NOT NULL,
	`json` text NOT NULL,
	`spoken` text NOT NULL
);
--> statement-breakpoint
CREATE TABLE `reminders` (
	`id` text PRIMARY KEY NOT NULL,
	`title` text NOT NULL,
	`created_at` integer NOT NULL,
	`updated_at` integer NOT NULL,
	`due_at` integer NOT NULL,
	`local_time` text NOT NULL,
	`tz` text NOT NULL,
	`recurrence_json` text,
	`prealert_min` integer NOT NULL,
	`channel` text NOT NULL,
	`state` text NOT NULL,
	`repeats` integer DEFAULT 0 NOT NULL,
	`next_fire_at` integer,
	`late` integer DEFAULT false NOT NULL,
	`speech_unsafe` integer DEFAULT false NOT NULL,
	`created_by` text NOT NULL,
	`turn_id` text,
	`task_id` text,
	`last_fired_date` text
);
--> statement-breakpoint
CREATE INDEX `reminders_next_fire_at_idx` ON `reminders` (`next_fire_at`);--> statement-breakpoint
CREATE TABLE `rules` (
	`id` integer PRIMARY KEY AUTOINCREMENT NOT NULL,
	`kind` text NOT NULL,
	`source` text,
	`sender_key` text,
	`category` text,
	`created_at` integer NOT NULL,
	`origin` text NOT NULL
);
--> statement-breakpoint
CREATE TABLE `sessions` (
	`id` integer PRIMARY KEY AUTOINCREMENT NOT NULL,
	`started_at` integer NOT NULL,
	`reason` text NOT NULL,
	`ended_at` integer
);
--> statement-breakpoint
CREATE TABLE `tasks` (
	`id` text PRIMARY KEY NOT NULL,
	`title` text NOT NULL,
	`notes` text,
	`due_at` integer,
	`status` text NOT NULL,
	`created_at` integer NOT NULL,
	`updated_at` integer NOT NULL,
	`done_at` integer,
	`created_by` text NOT NULL,
	`speech_unsafe` integer DEFAULT false NOT NULL
);
--> statement-breakpoint
ALTER TABLE `messages` ADD `speech_unsafe` integer DEFAULT false NOT NULL;--> statement-breakpoint
-- Rows written before the speech flag: tainted counts as unsafe to speak (conservative).
UPDATE `messages` SET `speech_unsafe` = `tainted`;