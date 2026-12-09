-- MySQL dump 10.13  Distrib 8.4.13, for Linux (aarch64)
--
-- Host: localhost    Database: db
-- ------------------------------------------------------
-- Server version	8.4.13

/*!40101 SET @OLD_CHARACTER_SET_CLIENT=@@CHARACTER_SET_CLIENT */;
/*!40101 SET @OLD_CHARACTER_SET_RESULTS=@@CHARACTER_SET_RESULTS */;
/*!40101 SET @OLD_COLLATION_CONNECTION=@@COLLATION_CONNECTION */;
/*!50503 SET NAMES utf8mb4 */;
/*!40103 SET @OLD_TIME_ZONE=@@TIME_ZONE */;
/*!40103 SET TIME_ZONE='+00:00' */;
/*!40014 SET @OLD_UNIQUE_CHECKS=@@UNIQUE_CHECKS, UNIQUE_CHECKS=0 */;
/*!40014 SET @OLD_FOREIGN_KEY_CHECKS=@@FOREIGN_KEY_CHECKS, FOREIGN_KEY_CHECKS=0 */;
/*!40101 SET @OLD_SQL_MODE=@@SQL_MODE, SQL_MODE='NO_AUTO_VALUE_ON_ZERO' */;
/*!40111 SET @OLD_SQL_NOTES=@@SQL_NOTES, SQL_NOTES=0 */;

--
-- Table structure for table `Odd Name`
--

DROP TABLE IF EXISTS `Odd Name`;
/*!40101 SET @saved_cs_client     = @@character_set_client */;
/*!50503 SET character_set_client = utf8mb4 */;
CREATE TABLE `Odd Name` (
  `a b` varchar(10) DEFAULT NULL,
  `x` int DEFAULT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
/*!40101 SET character_set_client = @saved_cs_client */;

--
-- Dumping data for table `Odd Name`
--

LOCK TABLES `Odd Name` WRITE;
/*!40000 ALTER TABLE `Odd Name` DISABLE KEYS */;
INSERT INTO `Odd Name` VALUES ('x',1);
/*!40000 ALTER TABLE `Odd Name` ENABLE KEYS */;
UNLOCK TABLES;

--
-- Table structure for table `empty_t`
--

DROP TABLE IF EXISTS `empty_t`;
/*!40101 SET @saved_cs_client     = @@character_set_client */;
/*!50503 SET character_set_client = utf8mb4 */;
CREATE TABLE `empty_t` (
  `id` int DEFAULT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
/*!40101 SET character_set_client = @saved_cs_client */;

--
-- Dumping data for table `empty_t`
--

LOCK TABLES `empty_t` WRITE;
/*!40000 ALTER TABLE `empty_t` DISABLE KEYS */;
/*!40000 ALTER TABLE `empty_t` ENABLE KEYS */;
UNLOCK TABLES;

--
-- Table structure for table `people`
--

DROP TABLE IF EXISTS `people`;
/*!40101 SET @saved_cs_client     = @@character_set_client */;
/*!50503 SET character_set_client = utf8mb4 */;
CREATE TABLE `people` (
  `id` int unsigned NOT NULL AUTO_INCREMENT,
  `name` varchar(100) NOT NULL,
  `active` tinyint(1) DEFAULT NULL,
  `small` smallint DEFAULT NULL,
  `big` bigint unsigned DEFAULT NULL,
  `price` decimal(10,2) DEFAULT NULL,
  `ratio` float DEFAULT NULL,
  `score` double DEFAULT NULL,
  `born` date DEFAULT NULL,
  `seen` datetime(3) DEFAULT NULL,
  `stamp` timestamp NULL DEFAULT NULL,
  `at_time` time DEFAULT NULL,
  `yr` year DEFAULT NULL,
  `avatar` blob,
  `code` binary(4) DEFAULT NULL,
  `bits` bit(8) DEFAULT NULL,
  `mood` enum('happy','sad') DEFAULT NULL,
  `tags` set('a','b','c') DEFAULT NULL,
  `doc` json DEFAULT NULL,
  `note` text,
  PRIMARY KEY (`id`),
  KEY `name_idx` (`name`)
) ENGINE=InnoDB AUTO_INCREMENT=4 DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
/*!40101 SET character_set_client = @saved_cs_client */;

--
-- Dumping data for table `people`
--

LOCK TABLES `people` WRITE;
/*!40000 ALTER TABLE `people` DISABLE KEYS */;
INSERT INTO `people` VALUES (1,'O\'Brien \\ back',1,-5,18446744073709551615,10.50,1.5,22500000000,'2026-12-07','2026-12-07 09:30:00.123','2026-12-07 08:30:00','12:34:56',2026,_binary '\0�\n\'',_binary 'ab\0c',_binary '�','happy','a,c','{\"k\": \"v\\n\"}','line1\nline2	tab\r\Z end'),(2,'Ünïcödé 日本 😀',0,NULL,NULL,NULL,NULL,NULL,'0000-00-00','0000-00-00 00:00:00.000',NULL,'-838:59:59',NULL,NULL,NULL,NULL,NULL,'',NULL,''),(3,'\"quoted\" `tick` ;),(',NULL,NULL,0,-0.01,NULL,NULL,'2026-02-00',NULL,NULL,NULL,NULL,'',NULL,NULL,'sad',NULL,'[1, 2]',NULL);
/*!40000 ALTER TABLE `people` ENABLE KEYS */;
UNLOCK TABLES;
/*!40103 SET TIME_ZONE=@OLD_TIME_ZONE */;

/*!40101 SET SQL_MODE=@OLD_SQL_MODE */;
/*!40014 SET FOREIGN_KEY_CHECKS=@OLD_FOREIGN_KEY_CHECKS */;
/*!40014 SET UNIQUE_CHECKS=@OLD_UNIQUE_CHECKS */;
/*!40101 SET CHARACTER_SET_CLIENT=@OLD_CHARACTER_SET_CLIENT */;
/*!40101 SET CHARACTER_SET_RESULTS=@OLD_CHARACTER_SET_RESULTS */;
/*!40101 SET COLLATION_CONNECTION=@OLD_COLLATION_CONNECTION */;
/*!40111 SET SQL_NOTES=@OLD_SQL_NOTES */;

-- Dump completed on 2026-12-09 22:20:35
